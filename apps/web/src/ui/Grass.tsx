// A role's or team member's calls laid out by day in Bremen's brass, deeper on
// busier days. Days are the viewer's local days.
import { useMemo } from "preact/hooks";
import { counted, day } from "../app/format";
import { tipped } from "./tips";

const DAY_MS = 86_400_000;
const MONTH = new Intl.DateTimeFormat("en-US", { month: "short" });

function midnight(ms: number): number {
  const date = new Date(ms);
  return new Date(date.getFullYear(), date.getMonth(), date.getDate()).getTime();
}
// Days are added by calendar, not by 24 hours, so daylight saving keeps them whole.
function addDays(ms: number, days: number): number {
  const date = new Date(ms);
  return new Date(date.getFullYear(), date.getMonth(), date.getDate() + days).getTime();
}
function monday(ms: number): number {
  return addDays(midnight(ms), -((new Date(ms).getDay() + 6) % 7));
}
// Calls per day, or per week with `monday`.
function counts(starts: readonly number[], key: (ms: number) => number = midnight): Map<number, number> {
  const tally = new Map<number, number>();
  for (const start of starts) {
    const at = key(start);
    tally.set(at, (tally.get(at) ?? 0) + 1);
  }
  return tally;
}
function weekStarts(weeks: number, now: number): number[] {
  const last = monday(now);
  return Array.from({ length: weeks }, (_, i) => addDays(last, (i - weeks + 1) * 7));
}

// Product decision: a day's brass deepens at 1, 2, 4 and 7 calls; a week's at
// 1, 4, 10 and 20.
const DAY_STEPS = [1, 2, 4, 7];
const WEEK_STEPS = [1, 4, 10, 20];
function step(n: number, steps: readonly number[]): number {
  return steps.filter((s) => n >= s).length;
}

// Monday to Sunday down each column, one column per week, ending this week.
export function RoleGrass({ starts, weeks, now = Date.now() }: { starts: readonly number[]; weeks: number; now?: number }) {
  const days = useMemo(() => counts(starts), [starts]);
  const columns = weekStarts(weeks, now);
  const today = midnight(now);
  return (
    <div class="grass">
      <div class="grass-months" aria-hidden="true">
        {columns.map((week, i) => (i > 0 && new Date(week).getMonth() !== new Date(columns[i - 1]!).getMonth()
          ? <span key={week} style={{ "--column": i }}>{MONTH.format(week)}</span> : null))}
      </div>
      <div class="grass-weekdays" aria-hidden="true"><span>Mon</span><span /><span>Wed</span><span /><span>Fri</span><span /><span /></div>
      <div class="grass-days">
        {columns.flatMap((week) => Array.from({ length: 7 }, (_, row) => {
          const date = addDays(week, row);
          if (date > today) return <i key={date} class="grass-later" />;
          const n = days.get(date) ?? 0;
          return <i key={date} class={`grass-step-${step(n, DAY_STEPS)}`} {...tipped(`${counted(n, "call")} on ${day(date)}`)} />;
        }))}
      </div>
    </div>
  );
}

// One cell per week. Weeks before the member's first call here are not drawn,
// so a role that joined later starts later.
export function WeekGrass({ starts, weeks, now = Date.now() }: { starts: readonly number[]; weeks: number; now?: number }) {
  const columns = weekStarts(weeks, now);
  const first = starts.length ? monday(starts[0]!) : Infinity;
  const perWeek = useMemo(() => counts(starts, monday), [starts]);
  return (
    <span class="week-grass">
      {columns.map((week) => {
        if (week < first) return <i key={week} class="grass-later" />;
        const n = perWeek.get(week) ?? 0;
        return <i key={week} class={`grass-step-${step(n, WEEK_STEPS)}`} {...tipped(`${counted(n, "call")} in the week of ${day(week)}`)} />;
      })}
    </span>
  );
}
