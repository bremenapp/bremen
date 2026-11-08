// A small runtime schema for the Native contract. Each wire type is written once
// as a schema; its TypeScript type is inferred from it, so the type and the
// check cannot drift apart. The contract check and debug builds validate host
// replies with these schemas; release builds trust the host and skip the work.
//
// Field rules follow the Rust host's serde shapes:
// - a plain field must be present and non-null;
// - `nullable` must be present and may be null;
// - `optional` may be missing or null.
// Unknown fields are ignored, as the host may add facts the screens do not use.

export class ContractError extends Error {}

export interface Schema<T> {
  readonly check: (value: unknown, path: string) => void;
  // Phantom marker for type inference only.
  readonly _type?: T;
}
interface OptionalSchema<T> extends Schema<T> {
  readonly optional: true;
}

export type Infer<S> = S extends Schema<infer T> ? T : never;

function fail(path: string, expected: string, value: unknown): never {
  const shown = value === undefined ? "missing" : JSON.stringify(value)?.slice(0, 80);
  throw new ContractError(`${path || "reply"}: expected ${expected}, got ${shown}`);
}
function make<T>(check: (value: unknown, path: string) => void): Schema<T> {
  return { check };
}

export const str = make<string>((v, p) => typeof v === "string" || fail(p, "a string", v));
export const num = make<number>((v, p) => (typeof v === "number" && Number.isFinite(v)) || fail(p, "a number", v));
export const int = make<number>((v, p) => Number.isInteger(v) || fail(p, "an integer", v));
export const bool = make<boolean>((v, p) => typeof v === "boolean" || fail(p, "a boolean", v));
export const isTrue = make<true>((v, p) => v === true || fail(p, "true", v));
// Arbitrary JSON the screens read loosely, such as provider detail.
export type JSONValue = null | boolean | number | string | readonly JSONValue[] | { readonly [key: string]: JSONValue };
export const json = make<JSONValue>(() => {});

export function lit<const L extends readonly string[]>(...values: L): Schema<L[number]> {
  return make((v, p) => (typeof v === "string" && values.includes(v)) || fail(p, `one of ${values.join("|")}`, v));
}

export function nullable<T>(inner: Schema<T>): Schema<T | null> {
  return make((v, p) => {
    if (v === undefined) fail(p, "a present value or null", v);
    if (v !== null) inner.check(v, p);
  });
}

export function optional<T>(inner: Schema<T>): OptionalSchema<T | null | undefined> {
  return {
    optional: true,
    check: (v, p) => {
      if (v !== undefined && v !== null) inner.check(v, p);
    },
  };
}

export function arr<T>(inner: Schema<T>): Schema<readonly T[]> {
  return make((v, p) => {
    if (!Array.isArray(v)) fail(p, "an array", v);
    v.forEach((item, i) => inner.check(item, `${p}[${i}]`));
  });
}

export function record<T>(inner: Schema<T>): Schema<Readonly<Record<string, T>>> {
  return make((v, p) => {
    if (typeof v !== "object" || v === null || Array.isArray(v)) fail(p, "an object", v);
    for (const [key, item] of Object.entries(v)) inner.check(item, `${p}.${key}`);
  });
}

type Shape = Record<string, Schema<unknown>>;
type OptionalKeys<S extends Shape> = { [K in keyof S]: S[K] extends OptionalSchema<unknown> ? K : never }[keyof S];
type RequiredKeys<S extends Shape> = Exclude<keyof S, OptionalKeys<S>>;
type Simplify<T> = { [K in keyof T]: T[K] } & {};
export type ObjectOf<S extends Shape> = Simplify<
  { readonly [K in RequiredKeys<S>]: Infer<S[K]> } & { readonly [K in OptionalKeys<S>]?: Infer<S[K]> }
>;

export function obj<S extends Shape>(shape: S): Schema<ObjectOf<S>> {
  return make((v, p) => {
    if (typeof v !== "object" || v === null || Array.isArray(v)) fail(p, "an object", v);
    const fields = v as Record<string, unknown>;
    for (const [key, schema] of Object.entries(shape)) schema.check(fields[key], `${p}.${key}`);
  });
}

// One of several schemas; the first that accepts the value wins.
export function oneOf<const S extends readonly Schema<unknown>[]>(...schemas: S): Schema<Infer<S[number]>> {
  return make((v, p) => {
    const errors: string[] = [];
    for (const schema of schemas) {
      try {
        schema.check(v, p);
        return;
      } catch (error) {
        errors.push((error as Error).message);
      }
    }
    throw new ContractError(errors.join(" / "));
  });
}

// An enum with associated values, in the shape the core keeps from Swift's
// Codable: one key naming the case, holding that case's fields, e.g. {"user": {"id": "…"}} or {"lead": {"_0": {…}}}.
type CaseOf<C extends Shape> = { [K in keyof C]: { readonly [P in K]: Infer<C[K]> } }[keyof C];
export function cases<C extends Shape>(shape: C): Schema<CaseOf<C>> {
  return make((v, p) => {
    if (typeof v !== "object" || v === null || Array.isArray(v)) fail(p, "an enum object", v);
    const keys = Object.keys(v);
    const key = keys[0];
    if (keys.length !== 1 || key === undefined || !(key in shape)) fail(p, `one of ${Object.keys(shape).join("|")}`, v);
    shape[key]!.check((v as Record<string, unknown>)[key], `${p}.${key}`);
  });
}

// Defers a schema so recursive types can refer to themselves.
export function lazy<T>(get: () => Schema<T>): Schema<T> {
  return make((v, p) => get().check(v, p));
}

export function validate<T>(schema: Schema<T>, value: unknown): T {
  schema.check(value, "");
  return value as T;
}
