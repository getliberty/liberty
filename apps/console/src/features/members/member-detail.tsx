import type { UseMutationOptions } from "@tanstack/react-query";
import { UserMinus } from "lucide-react";
import type { ReactNode } from "react";
import type { Confirmed, ConfirmOutcome } from "@/features/confirm/confirm";
import { ConfirmedAction } from "@/features/confirm/confirmed-action";
import type { ConsoleConfirmQuestion } from "@/generated/types.gen";
import { Badge } from "@/ui/badge";
import { DetailSection, Fact, Facts } from "@/ui/detail";
import { Ident } from "@/ui/ident";

/** One member of a project or organization, open: their role, a role change, and removal. */
export function MemberDetail<R extends Confirmed>(props: {
  user: string;
  email?: string | null;
  roleTitle: string;
  removal: UseMutationOptions<ConfirmOutcome, Error, R>;
  target: R;
  roleChange?: ReactNode;
  canRemove?: boolean;
  /** What removing takes away, said before anything is asked. */
  removing: string;
  /** What removing means, shown with the server's question. */
  consequence: (question: ConsoleConfirmQuestion) => ReactNode;
}) {
  return (
    <>
      <Facts>
        <Fact term="User id">
          <Ident value={props.user} label="user id" className="-ml-px" />
        </Fact>
        {props.email && (
          <Fact term="Email">
            <span className="wrap-anywhere">{props.email}</span>
          </Fact>
        )}
        <Fact term="Role">
          <Badge>{props.roleTitle}</Badge>
        </Fact>
      </Facts>
      {props.roleChange && <DetailSection title="Change role">{props.roleChange}</DetailSection>}
      {(props.canRemove ?? true) && (
        <DetailSection title="Remove member" description={props.removing}>
          <ConfirmedAction
            mutation={props.removal}
            target={props.target}
            label="Remove"
            icon={UserMinus}
            title="Remove member"
            consequence={props.consequence}
          />
        </DetailSection>
      )}
    </>
  );
}
