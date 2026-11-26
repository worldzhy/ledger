export function BrandLogo() {
  return (
    <div className="flex items-center gap-2.5">
      <span className="grid h-7 w-7 place-items-center rounded-[5px] bg-brand shadow-sm">
        <span className="font-display text-[15px] font-semibold leading-none text-white">l</span>
      </span>
      <span className="font-display text-[19px] font-semibold tracking-tight text-foreground">ledger</span>
    </div>
  );
}
