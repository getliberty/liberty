import { age, exactInstant } from "./dates";
import { Tooltip } from "./tooltip";

/** How long ago something happened, with the exact UTC moment on hover and focus. */
export function RelativeTime(props: { at: string; now: number; className?: string }) {
  return (
    <Tooltip content={exactInstant(props.at)}>
      {/* biome-ignore lint/a11y/noNoninteractiveTabindex: focus reveals the exact time to keyboard users. */}
      <time tabIndex={0} dateTime={props.at} className={props.className}>
        {age(props.at, props.now)}
      </time>
    </Tooltip>
  );
}
