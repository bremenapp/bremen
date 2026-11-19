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

// Snapshots from the core are plain JSON, so an equal one serializes the same.
export function sameJSON(a: unknown, b: unknown): boolean {
  return a === b || JSON.stringify(a) === JSON.stringify(b);
}

export function useStore<T extends object, S>(
  store: Store<T>, select: (state: T) => S, equal: (a: S, b: S) => boolean = Object.is,
): S {
  const [, redraw] = useReducer((n: number) => n + 1, 0);
  const selected = select(store.state);
  const last = useRef(selected);
  last.current = selected;
  const selector = useRef(select);
  selector.current = select;
  const equalRef = useRef(equal);
  equalRef.current = equal;
  useEffect(() => {
    const check = () => {
      if (!equalRef.current(selector.current(store.state), last.current)) redraw(0);
    };
    const unsubscribe = store.subscribe(check);
    // The effect runs after the first paint; a change that came in between,
    // such as a new pane's first reply, would otherwise never redraw.
    check();
    return unsubscribe;
  }, [store]);
  return selected;
}

// The whole current state, redrawn only when one of `keys` changes: for a
// screen that hands the state to model helpers but depends on a few fields.
// List every field the screen and those helpers read.
export function useStoreKeys<T extends object>(store: Store<T>, keys: readonly (keyof T)[]): T {
  useStore(store, (state) => keys.map((key) => state[key]), (a, b) => a.every((value, i) => Object.is(value, b[i])));
  return store.state;
}
