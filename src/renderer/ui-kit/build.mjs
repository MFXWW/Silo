import { readdir, readFile, writeFile, mkdir } from 'node:fs/promises';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const srcDir = join(here, 'js');
const distDir = join(here, 'dist');
const outFile = join(distDir, 'sui.js');

const files = (await readdir(srcDir)).filter((f) => f.endsWith('.js')).sort();
if (!files.length) {
  console.error('no source files in', srcDir);
  process.exit(1);
}

const chunks = [];
for (const file of files) {
  const text = await readFile(join(srcDir, file), 'utf8');
  chunks.push(`/* ---------- ${file} ---------- */\n${text.trim()}\n`);
}

const banner = `/*! sui.js v0.1.0 | keyboard-first UI kit for Silo | generated, do not edit */\n`;
const output = `${banner}(function () {\n'use strict';\n\n${chunks.join('\n')}\n})();\n`;

await mkdir(distDir, { recursive: true });
await writeFile(outFile, output, 'utf8');

const kb = (Buffer.byteLength(output, 'utf8') / 1024).toFixed(1);
console.log(`built ${files.length} modules -> dist/sui.js (${kb} kB)`);
