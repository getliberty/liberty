import { type CSSProperties, type ReactNode, useState } from "react";
import "./panes.css";

const minimum = 36;
const maximum = 100 - minimum;
const equal = 50;

/** Resizing changes the grid tracks without rerendering either editor. */
export function Panes({ query, children }: { query: ReactNode; children: ReactNode }) {
  const [width, setWidth] = useState(equal);
  const resize = (next: number) => setWidth(Math.min(maximum, Math.max(minimum, Math.round(next))));
  return (
    <div className="groq-panes" style={{ "--query-width": `${width}%` } as CSSProperties}>
      {query}
      <hr
        tabIndex={0}
        aria-label="Query pane width"
        aria-orientation="vertical"
        aria-valuemin={minimum}
        aria-valuemax={maximum}
        aria-valuenow={width}
        aria-valuetext={`${width}%`}
        title="Drag or use arrow keys to resize. Double-click to reset."
        className="pane-divider"
        onDoubleClick={() => setWidth(equal)}
        onKeyDown={(event) => {
          const actions: Record<string, number> = {
            ArrowLeft: width - 2,
            ArrowRight: width + 2,
            Home: minimum,
            End: maximum,
            Enter: equal,
          };
          const next = actions[event.key];
          if (typeof next !== "number") return;
          event.preventDefault();
          resize(next);
        }}
        onPointerDown={(event) => {
          if (event.isPrimary && event.button === 0)
            event.currentTarget.setPointerCapture(event.pointerId);
        }}
        onPointerMove={(event) => {
          const divider = event.currentTarget;
          if (!divider.hasPointerCapture(event.pointerId)) return;
          const bounds = divider.parentElement?.getBoundingClientRect();
          if (bounds?.width) resize((100 * (event.clientX - bounds.left)) / bounds.width);
        }}
      />
      {children}
    </div>
  );
}
