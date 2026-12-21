import symbol from "../../../brand/logos/peak-symbol.svg?no-inline";

export function Wordmark({ product, size = "md" }: { product?: string; size?: "md" | "lg" }) {
  const large = size === "lg";
  const pixels = large ? 30 : 22;
  return (
    <span className="inline-flex items-center gap-1.5 whitespace-nowrap">
      <img
        src={symbol}
        aria-hidden="true"
        alt=""
        width={pixels}
        height={pixels}
        className="shrink-0 dark:brightness-0 dark:invert"
      />
      <span
        className={
          large
            ? "text-[1.75rem] font-[650] tracking-[-0.026em]"
            : "text-xl font-[625] tracking-[-0.024em]"
        }
      >
        Libe<span className="mr-[0.02em]">r</span>ty
      </span>
      {product && (
        <span className="ml-1.5 border-l pl-3 text-sm font-medium text-muted-foreground">
          {product}
        </span>
      )}
    </span>
  );
}
