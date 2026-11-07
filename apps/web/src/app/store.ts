// A small observable store. Screens read a slice with useStore and redraw only
// when that slice changes by identity, so updates keep untouched DOM (and any
// text selection in it) in place.
import { useEffect, useReducer, useRef } from "preact/hooks";

export class Store<T extends object> {
  private listeners = new Set<() => void>();
  constructor(private value: T) {}
  get state(): T {
    return this.value;
  }
  set(patch: Partial<T> | ((state: T) => Partial<T>)): void {
    const next = typeof patch === "function" ? patch(this.value) : patch;
    // A patch that changes nothing wakes no screen.
    if (Object.entries(next).every(([key, value]) => Object.is(this.value[key as keyof T], value))) return;
    this.value = { ...this.value, ...next };
    for (const listener of this.listeners) listener();
  }
  subscribe(listener: () => void): () => void {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  }
}

export function useStore<T extends object, S>(store: Store<T>, select: (state: T) => S): S {
  const [, redraw] = useReducer((n: number) => n + 1, 0);
  const selected = select(store.state);
  const last = useRef(selected);
  last.current = selected;
  const selector = useRef(select);
  selector.current = select;
  useEffect(
    () =>
      store.subscribe(() => {
        if (!Object.is(selector.current(store.state), last.current)) redraw(0);
      }),
    [store],
  );
  return selected;
}
