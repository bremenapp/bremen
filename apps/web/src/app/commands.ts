// Menu commands by name. main.tsx sets the handler the app menu uses, so ⌘K
// runs an action exactly as its menu item does.
import type { ShellEvents } from "../native/host";

export type Command = ShellEvents["command"];

let handler: (command: Command) => void = () => {};
export function setCommandHandler(run: (command: Command) => void): void {
  handler = run;
}
export function runCommand(command: Command): void {
  handler(command);
}
