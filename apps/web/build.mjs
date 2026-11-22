// Usage: node build.mjs [--debug] | --tests | --contract
//
// Bundles the page into target/web (index.html, app.js, app.css, the chunks
// app.js imports on first use, fonts and licenses.txt), which apps/shell
// embeds when it builds. --debug keeps names
// readable and validates every host reply against the Native schemas. --tests
// bundles tests/*.test.ts into target/web-tests for `node --test`, and
// --contract bundles the Native contract checker into target/web-contract.
// Every npm package that ends up in the page needs its license text in
// licenses/<package>.txt; the build fails otherwise.
// The page's files are rewritten only when their bytes change, so an
// unchanged page does not make the shell rebuild.
import { build } from "esbuild";
import { existsSync, mkdirSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join, relative } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const root = join(here, "../..");
const args = new Set(process.argv.slice(2));
const common = {
  bundle: true,
  jsx: "automatic",
  jsxImportSource: "preact",
  logLevel: "warning",
};
const node = { ...common, platform: "node", format: "esm", target: "node20", define: { __VALIDATE__: "true" } };

if (args.has("--tests")) {
  const out = join(root, "target/web-tests");
  rmSync(out, { recursive: true, force: true });
  const tests = readdirSync(join(here, "tests")).filter((name) => /\.test\.tsx?$/.test(name));
  await build({
    ...node,
    entryPoints: tests.map((name) => join(here, "tests", name)),
    outdir: out,
    outExtension: { ".js": ".mjs" },
    loader: { ".css": "empty" },
  });
} else if (args.has("--contract")) {
  const out = join(root, "target/web-contract");
  rmSync(out, { recursive: true, force: true });
  await build({ ...node, entryPoints: [join(here, "contract/check.ts")], outfile: join(out, "check.mjs") });
} else {
  const debug = args.has("--debug");
  const out = join(root, "target/web");
  const result = await build({
    ...common,
    entryPoints: { app: join(here, "src/main.tsx") },
    outdir: out,
    write: false,
    // Modules, so code a screen needs only when opened (the terminal's
    // xterm.js) loads then instead of at start.
    format: "esm",
    splitting: true,
    chunkNames: "[name]-[hash]",
    // WebKit on macOS 26.
    target: "safari26",
    minify: !debug,
    sourcemap: debug ? "inline" : false,
    legalComments: "none",
    // Fonts are copied next to the page, not inlined.
    external: ["fonts/*"],
    define: { __VALIDATE__: debug ? "true" : "false" },
    metafile: true,
  });
  const files = new Map(result.outputFiles.map((file) => [relative(out, file.path), file.contents]));
  files.set("index.html", readFileSync(join(here, "index.html")));
  const fontsFolder = join(root, "apps/web/fonts");
  const fonts = readdirSync(fontsFolder);
  for (const name of fonts.filter((name) => name.endsWith(".ttf"))) {
    files.set(join("fonts", name), readFileSync(join(fontsFolder, name)));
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
    if (!existsSync(file)) throw new Error(`${name} is bundled into the page but apps/web/licenses has no license for it.`);
    notices.push(`${name}\n\n${readFileSync(file, "utf8").trim()}\n`);
  }
  for (const name of fonts.filter((name) => name.endsWith(".txt")).sort()) {
    notices.push(`${name.replace(/-OFL\.txt$/, "")} font\n\n${readFileSync(join(fontsFolder, name), "utf8").trim()}\n`);
  }
  files.set("licenses.txt", Buffer.from(notices.join("\n" + "-".repeat(72) + "\n\n")));
  sync(out, files);
}

// Writes each file whose bytes differ and removes files the page no longer has.
function sync(folder, files) {
  const existing = existsSync(folder) ? readdirSync(folder, { recursive: true, withFileTypes: true }) : [];
  for (const entry of existing) {
    const path = relative(folder, join(entry.parentPath, entry.name));
    if (entry.isFile() && !files.has(path)) rmSync(join(folder, path));
  }
  for (const [path, contents] of files) {
    const target = join(folder, path);
    if (existsSync(target) && Buffer.compare(readFileSync(target), Buffer.from(contents)) === 0) continue;
    mkdirSync(dirname(target), { recursive: true });
    writeFileSync(target, contents);
  }
}
