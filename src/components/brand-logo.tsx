export function BrandLogo() {
  return (
    <div className="flex items-center gap-1.5">
      <span className="grid h-4 w-4 place-items-center rounded-[3px] bg-brand">
        <span className="font-display text-[9px] font-semibold leading-none text-white">1</span>
      </span>
      <span className="font-display text-[13px] font-semibold tracking-tight text-foreground">ledger</span>
    </div>
  );
}
