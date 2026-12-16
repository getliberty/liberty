import primary from "../../../../../docs/brand/logos/logo-color.svg?no-inline";
import reverse from "../../../../../docs/brand/logos/logo-reverse.svg?no-inline";
import { useTheme } from "../theme/context";

/** Liberty lettering stays outlined. Load only the local artwork for the resolved theme. */
export function Wordmark({ product, size = "md" }: { product?: string; size?: "md" | "lg" }) {
  const { theme } = useTheme();
  return (
    <span className="inline-flex items-center gap-2.5">
      <img
        src={theme === "dark" ? reverse : primary}
        aria-hidden="true"
        alt=""
        width={size === "lg" ? 139 : 110}
        className="aspect-[485/100] shrink-0"
      />
      <span className="sr-only">Liberty</span>
      {product && (
        <span className="border-l pl-2.5 text-sm font-medium text-muted-foreground">{product}</span>
      )}
    </span>
  );
}
