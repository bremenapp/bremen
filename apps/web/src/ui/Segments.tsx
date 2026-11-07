// Two or three choices with a pill that slides to the selected one.
export function Segments<Value extends string>({ options, value, choose, width }: {
  options: readonly (readonly [Value, string])[];
  value: Value;
  choose: (value: Value) => void;
  width?: number;
}) {
  const index = Math.max(0, options.findIndex(([option]) => option === value));
  return (
    <div class="segments" role="tablist" style={{ width, gridTemplateColumns: `repeat(${options.length}, 1fr)` }}>
      <span class="segments-pill" style={{ width: `calc((100% - 4px) / ${options.length})`, transform: `translateX(${index * 100}%)` }} />
      {options.map(([option, title]) => (
        <button type="button" key={option} role="tab" aria-selected={option === value}
          class={`segment${option === value ? " on" : ""}`} onClick={() => choose(option)}>
          {title}
        </button>
      ))}
    </div>
  );
}
