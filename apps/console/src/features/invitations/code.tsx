import { OneTimeSecret } from "@/features/one-time-secret";
import type { InviteIssued } from "@/generated/types.gen";

export function InvitationCode({
  heading,
  issued,
  onDone,
  expires,
}: {
  heading: string;
  expires?: string;
  issued: Pick<InviteIssued, "delivery" | "code">;
  onDone: () => void;
}) {
  return (
    <OneTimeSecret
      label="Invite code"
      noun="code"
      heading={heading}
      secret={issued.code}
      onDone={onDone}
    >
      {issued.delivery === "sent" ? (
        <span role="status">Invitation email sent.</span>
      ) : (
        <>
          {issued.delivery === "failed" && (
            <span role="alert" className="font-medium text-warning">
              Email delivery failed.{" "}
            </span>
          )}
          Share this code privately with the invitee for their next sign-in.
        </>
      )}{" "}
      {expires && `Expires ${expires}. `}The code disappears when you leave or choose Done.
      Reissuing replaces it.
    </OneTimeSecret>
  );
}
