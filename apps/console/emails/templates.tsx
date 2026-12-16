import { readFile } from "node:fs/promises";
import { render, toPlainText } from "@react-email/render";
import { Message } from "./message";
import { light } from "./theme";

function invitation(mark: string, preview: boolean, admin = false) {
  const values = preview
    ? {
        project: "Northwind Studio",
        link: `https://console.example.org/console/?invite=${admin ? "admin" : "1"}`,
        expires: "2026-12-27T10:00:00Z",
        code: "example-only-RcTGz0PaHqUo2C-rlWDVyLJ4u9xw",
      }
    : { project: "{{project}}", link: "{{link}}", expires: "{{expires}}", code: "{{code}}" };
  return (
    <Message
      mark={mark}
      preview={
        admin
          ? "Review your invitation to administer this Liberty instance."
          : "Use the invitation code to join your project in Liberty."
      }
      title={admin ? "Administrator invitation" : "Project invitation"}
      action="Open invitation"
      link={values.link}
      footer="Keep the code private. Ignore this email if you did not expect it."
    >
      <p style={{ margin: 0 }}>
        {admin ? (
          <>
            Accepting grants <strong>instance administrator</strong> access, including user
            management, operational data and the ability to invite other administrators.
          </>
        ) : (
          <>
            You are invited to join project <strong>{values.project}</strong> on Liberty.
          </>
        )}
      </p>
      <p style={{ margin: "12px 0 20px" }}>
        {admin
          ? "Only continue if you trust this instance. Sign in with your existing account or select “Create a new administrator account” and choose a password."
          : "Sign in with your existing local account for this email address."}
      </p>
      <div className="secondary" style={{ color: light.secondary, fontSize: 14 }}>
        Enter this invitation code before {values.expires} (UTC)
      </div>
      <p
        className="key"
        style={{
          borderRadius: 8,
          padding: "12px 14px",
          margin: "8px 0 0",
          fontFamily: '"Geist Mono", Menlo, Consolas, monospace',
          fontSize: 15,
          color: light.action,
          backgroundColor: light.selected,
          wordBreak: "break-all",
        }}
      >
        {values.code}
      </p>
    </Message>
  );
}

function alert(mark: string, preview: boolean) {
  const values = preview
    ? {
        title: "Backup failed",
        link: "https://console.example.org/console/",
        detail:
          "The latest backup did not complete. Check the backup job log before starting another run.",
      }
    : { title: "{{title}}", link: "{{link}}", detail: "{{detail}}" };
  return (
    <Message
      mark={mark}
      preview="An operational update from your Liberty instance."
      title={values.title}
      action="Open Console"
      link={values.link}
      footer="You received this message because this address is configured for Liberty operational alerts."
    >
      <p style={{ margin: 0 }}>{values.detail}</p>
    </Message>
  );
}

const templates = {
  invitation,
  administrator: (mark: string, preview: boolean) => invitation(mark, preview, true),
  alert,
};

export async function compile(preview = false) {
  const mark = preview
    ? `data:image/png;base64,${await readFile("../../docs/brand/icons/favicon-32.png", "base64")}`
    : "cid:mark@liberty";
  const files: Record<string, string> = {};
  for (const [name, template] of Object.entries(templates)) {
    const html = await render(template(mark, preview));
    files[`${name}.html`] = `${html}\n`;
    const text = toPlainText(html, {
      preserveNewlines: true,
      selectors: [
        { selector: "h1", options: { uppercase: false } },
        { selector: "a", options: { linkBrackets: ["\n", "\n"] } },
      ],
    });
    files[`${name}.txt`] = `${text.replace(/\n{3,}/g, "\n\n")}\n`;
  }
  return files;
}
