// @vitest-environment happy-dom

import { QueryClientProvider } from "@tanstack/react-query";
import { describe, expect, it, vi } from "vitest";
import { ThemeContext } from "@/app/theme/context";
import { createThemeStore } from "@/app/theme/preference";
import { ThemeSwitch } from "@/app/theme/theme-switch";
import { ConfirmDialog } from "@/features/confirm/confirm-dialog";
import { fitsBytes, utf8Bytes } from "@/features/contract";
import { CredentialsChoice } from "@/features/cors/add-form";
import { checkOrigin } from "@/features/cors/form";
import { canWrite, organizationsAllowing, writeAccess } from "@/features/me/access";
import { blankDraft, checkDraft } from "@/features/webhooks/form";
import type { PrincipalStanding } from "@/generated/types.gen";
import { vInviteCreate } from "@/generated/valibot.gen";
import { mount, openConsole, press, settle } from "./console-dom";
import { harness, success } from "./query-harness";

const developer = { level: "project", role: "developer" } as const;
const admin = { level: "project", role: "administrator" } as const;
const orgAdmin = { level: "organization", role: "administrator" } as const;

const viewerStanding: PrincipalStanding = {
  kind: "user",
  id: "viewer-1",
  instanceAdmin: false,
  organizations: [
    {
      organization: "acme",
      roles: ["member"],
      assignableRoles: ["member"],
      reads: ["org.get"],
      projectReads: [],
      writes: [],
      projectWrites: [],
    },
  ],
  projects: [
    {
      project: "p1",
      roles: ["viewer"],
      assignableRoles: ["viewer"],
      reads: ["project.get", "project.overview", "dataset.list", "member.list"],
      writes: [],
    },
  ],
  readRequirements: [
    { command: "org.get", needs: { level: "organization", role: "member" } },
    { command: "project.get", needs: { level: "project", role: "viewer" } },
    { command: "project.overview", needs: { level: "project", role: "viewer" } },
    { command: "dataset.list", needs: { level: "project", role: "viewer" } },
    { command: "member.list", needs: { level: "project", role: "viewer" } },
  ],
  writeRequirements: [
    { command: "org.update", needs: orgAdmin },
    { command: "org.delete", needs: orgAdmin },
    { command: "project.create", needs: orgAdmin },
    { command: "project.update", needs: developer },
    { command: "project.content_policy.set", needs: developer },
    { command: "project.delete", needs: admin },
    { command: "dataset.create", needs: developer },
    { command: "dataset.edit", needs: developer },
    { command: "dataset.delete", needs: developer },
  ],
};

describe("UTF-8 byte-based length limits", () => {
  it("counts UTF-8 bytes rather than UTF-16 code units", () => {
    expect(utf8Bytes("abc")).toBe(3);
    expect(utf8Bytes("é")).toBe(2);
    expect(utf8Bytes("🚀")).toBe(4);
    expect(fitsBytes(vInviteCreate.entries.email, `${"é".repeat(124)}@a.co`)).toBe(true);
    expect(fitsBytes(vInviteCreate.entries.email, `${"é".repeat(125)}@a.co`)).toBe(false);
  });

  it("rejects multi-byte CORS origins and webhook URLs exceeding byte caps", () => {
    const longHost = `https://${"ü".repeat(1024)}.example`;
    expect(longHost.length).toBeLessThan(2048);
    expect(utf8Bytes(longHost)).toBeGreaterThan(2048);
    expect(checkOrigin("p1", { origin: longHost, allowCredentials: false }).ok).toBe(false);

    const hookErrors = checkDraft({
      ...blankDraft,
      name: "Notify",
      url: `https://example.com/${"🚀".repeat(600)}`,
    });
    expect(hookErrors.url).toMatch(/bytes/);
  });
});

describe("role-gated write access from principal.me", () => {
  it("evaluates writeAccess, canWrite, and organizationsAllowing accurately", () => {
    const projectTarget = { project: "p1", organization: "acme" };
    expect(writeAccess(viewerStanding, projectTarget, "dataset.create")).toEqual({
      kind: "needs-role",
      role: developer,
    });
    expect(canWrite(viewerStanding, projectTarget, "dataset.create")).toBe(false);
    expect(canWrite(viewerStanding, projectTarget, "project.delete")).toBe(false);
    expect(organizationsAllowing(viewerStanding, "project.create")).toEqual([]);

    const adminStanding: PrincipalStanding = {
      ...viewerStanding,
      organizations: [
        {
          organization: "acme",
          roles: ["administrator"],
          assignableRoles: ["administrator", "member"],
          reads: ["org.get"],
          projectReads: [],
          writes: ["org.update", "org.delete", "project.create"],
          projectWrites: [],
        },
      ],
      projects: [
        {
          project: "p1",
          roles: ["administrator"],
          assignableRoles: ["administrator", "developer", "editor", "viewer"],
          reads: ["project.get", "project.overview", "dataset.list", "member.list"],
          writes: [
            "dataset.create",
            "project.update",
            "project.content_policy.set",
            "project.delete",
          ],
        },
      ],
    };
    expect(canWrite(adminStanding, projectTarget, "dataset.create")).toBe(true);
    expect(canWrite(adminStanding, projectTarget, "project.delete")).toBe(true);
    expect(organizationsAllowing(adminStanding, "project.create")).toEqual(["acme"]);
  });

  it("hides dataset create, edit, and delete buttons for a viewer", async () => {
    await openConsole("projects/p1/datasets", async (request) => {
      if (request.url.endsWith("principal.me")) return success(viewerStanding);
      if (request.url.endsWith("project.get")) {
        return success({
          id: "p1",
          organizationId: "acme",
          displayName: "Site",
          contentMcpPolicy: "drafts",
        });
      }
      if (request.url.endsWith("dataset.list")) {
        return success([{ name: "production", aclMode: "public", description: "Main" }]);
      }
      return success([]);
    });

    await settle(() => {
      expect(document.body.textContent).toContain("production");
      const labels = [...document.querySelectorAll("button")].map((b) => b.textContent?.trim());
      expect(labels).not.toContain("New dataset");
      expect(labels).not.toContain("Edit");
      expect(labels).not.toContain("Delete");
    });
  });
});

describe("unified FieldGroup fieldsets and consistent refusal placement", () => {
  it("renders ThemeSwitch and CredentialsChoice via FieldGroup with linked error", async () => {
    const theme = createThemeStore({
      storage: { getItem: () => null, setItem: () => {} },
      media: { matches: false, addEventListener: () => {}, removeEventListener: () => {} },
      root: { dataset: {}, style: { colorScheme: "" } },
    });
    await mount(
      <ThemeContext value={theme}>
        <ThemeSwitch />
        <CredentialsChoice
          checked={true}
          error="Wildcard origin cannot allow credentials."
          onChange={() => {}}
        />
      </ThemeContext>,
    );
    const fieldsets = document.querySelectorAll("fieldset");
    expect(fieldsets).toHaveLength(2);
    const credFieldset = fieldsets[1];
    const alert = credFieldset?.querySelector("[role=alert]");
    expect(alert?.textContent).toBe("Wildcard origin cannot allow credentials.");
    expect(credFieldset?.getAttribute("aria-describedby")).toBe(alert?.id);
  });

  it("keeps the confirmation visible while a destructive write is pending", async () => {
    const cancel = vi.fn();
    const confirm = vi.fn();
    await mount(
      <ConfirmDialog
        title="Delete project"
        question={{ command: "project.delete", subject: "p1", place: "p1", identity: "created:1" }}
        pending
        onCancel={cancel}
        onConfirm={confirm}
      >
        Delete p1?
      </ConfirmDialog>,
    );
    await press("Escape");
    expect(cancel).not.toHaveBeenCalled();
    const form = document.querySelector('[role="alertdialog"] form');
    expect(form?.getAttribute("aria-busy")).toBe("true");
    expect(form?.querySelector("button:enabled")).toBeNull();
    expect(form?.textContent).toContain("Applying");
  });

  it("renders destructive confirmation refusals through the shared FormStatus alert", async () => {
    const { queryClient } = harness();
    await mount(
      <QueryClientProvider client={queryClient}>
        <ConfirmDialog
          title="Delete project"
          question={{
            command: "project.delete",
            subject: "p1",
            place: "p1",
            identity: "created:1",
          }}
          pending={false}
          message="Project still has live datasets."
          onCancel={() => {}}
          onConfirm={() => {}}
        >
          Delete p1?
        </ConfirmDialog>
      </QueryClientProvider>,
    );
    const alert = document.querySelector("[role=alert]");
    expect(alert?.textContent).toBe("Project still has live datasets.");
  });
});
