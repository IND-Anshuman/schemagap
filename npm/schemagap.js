#!/usr/bin/env node
// Starts the program from the package for this system. npm installs only the one that fits.
"use strict";
const { spawn } = require("node:child_process");

const name = `schemagap-${process.platform}-${process.arch}`;
let program;
try {
  program = require.resolve(`${name}/bin/schemagap${process.platform === "win32" ? ".exe" : ""}`);
} catch {
  console.error(`schemagap: the package ${name} is missing. Either there is no schemagap for this system, or npm was told to leave out optional dependencies.`);
  process.exit(3);
}

const child = spawn(program, process.argv.slice(2), { stdio: "inherit" });
// The program cleans up its containers first, so wait for it instead of stopping before it.
process.on("SIGINT", () => {}); // the terminal sends Ctrl+C to both
for (const signal of ["SIGTERM", "SIGHUP"]) process.on(signal, () => child.kill(signal));
child.on("error", (e) => {
  console.error(`schemagap: cannot start ${program}: ${e.message}`);
  process.exit(3);
});
child.on("exit", (code) => process.exit(code ?? 3));
