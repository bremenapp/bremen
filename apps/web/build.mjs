// Usage: node build.mjs [--debug] | --tests | --contract
//
// Bundles the page into target/web (index.html, app.js, app.css, fonts and
// licenses.txt) for scripts/build-macos.sh to copy into the app. --debug keeps
// names readable and validates every host reply against the Native schemas.
// --tests bundles tests/*.test.ts into target/web-tests for `node --test`, and
// --contract bundles the Native contract checker into target/web-contract.
// Every npm package that ends up in the page needs its license text in
// licenses/<package>.txt; the build fails otherwise.
import { build } from "esbuild";
import { copyFileSync, mkdirSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const root = join(here, "../..");
const args = new Set(process.argv.slice(2));

if (args.has("--tests")) {
  const out = join(root, "target/web-tests");
  rmSync(out, { recursive: true, force: true });
  const tests = readdirSync(join(here, "tests")).filter((name) => name.endsWith(".test.ts") || name.endsWith(".test.tsx"));
  await build({
    entryPoints: tests.map((name) => join(here, "tests", name)),
    outdir: out,
    outExtension: { ".js": ".mjs" },
    bundle: true,
    platform: "node",
    format: "esm",
    target: "node20",
    jsx: "automatic",
    jsxImportSource: "preact",
    define: { __VALIDATE__: "true" },
    loader: { ".css": "empty" },
    logLevel: "warning",
  });
} else if (args.has("--contract")) {
  const out = join(root, "target/web-contract");
  rmSync(out, { recursive: true, force: true });
  await build({
    entryPoints: [join(here, "contract/check.ts")],
    outfile: join(out, "check.mjs"),
    bundle: true,
    platform: "node",
    format: "esm",
    target: "node20",
    define: { __VALIDATE__: "true" },
    logLevel: "warning",
  });
} else {
  const debug = args.has("--debug");
  const out = join(root, "target/web");
  rmSync(out, { recursive: true, force: true });
  mkdirSync(join(out, "fonts"), { recursive: true });
  const result = await build({
    entryPoints: { app: join(here, "src/main.tsx") },
    outdir: out,
    bundle: true,
    format: "iife",
    // WebKit on macOS 26.
    target: "safari26",
    jsx: "automatic",
    jsxImportSource: "preact",
    minify: !debug,
    sourcemap: debug ? "inline" : false,
    legalComments: "none",
    // Fonts are copied next to the page, not inlined.
    external: ["fonts/*"],
    define: { __VALIDATE__: debug ? "true" : "false" },
    metafile: true,
    logLevel: "warning",
  });
  copyFileSync(join(here, "index.html"), join(out, "index.html"));
  const fonts = join(root, "apps/macos/Fonts");
  for (const name of readdirSync(fonts).filter((name) => name.endsWith(".ttf"))) {
    copyFileSync(join(fonts, name), join(out, "fonts", name));
  }
  // One license file for the page: each bundled package, then the fonts.
  const packages = new Set();
  for (const input of Object.keys(result.metafile.inputs)) {
    const match = /node_modules\/((?:@[^/]+\/)?[^/]+)\//.exec(input);
    if (match) packages.add(match[1]);
  }
  const notices = [];
  for (const name of [...packages].sort()) {
    const file = join(here, "licenses", `${name.replace("/", "__")}.txt`);
    let text;
    try {
      text = readFileSync(file, "utf8");
    } catch {
      throw new Error(`${name} is bundled into the page but apps/web/licenses has no license for it.`);
    }
    notices.push(`${name}\n\n${text.trim()}\n`);
  }
  for (const name of readdirSync(fonts).filter((name) => name.endsWith(".txt")).sort()) {
    notices.push(`${name.replace(/-OFL\.txt$/, "")} font\n\n${readFileSync(join(fonts, name), "utf8").trim()}\n`);
  }
  writeFileSync(join(out, "licenses.txt"), notices.join("\n" + "-".repeat(72) + "\n\n"));
}
