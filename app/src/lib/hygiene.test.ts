import { readdirSync, readFileSync, statSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";

const SRC_ROOT = join(process.cwd(), "src");

function collectSourceFiles(dir: string): string[] {
  const out: string[] = [];
  for (const name of readdirSync(dir)) {
    const full = join(dir, name);
    const st = statSync(full);
    if (st.isDirectory()) {
      out.push(...collectSourceFiles(full));
    } else if (/\.(ts|tsx)$/.test(name) && !/\.test\.(ts|tsx)$/.test(name)) {
      out.push(full);
    }
  }
  return out;
}

describe("UI hygiene invariants", () => {
  const files = collectSourceFiles(SRC_ROOT);

  it("contains zero middot (U+00B7) separators in UI source files", () => {
    const offenders: string[] = [];
    for (const file of files) {
      const content = readFileSync(file, "utf8");
      if (content.includes("\u00B7")) {
        offenders.push(file.replace(SRC_ROOT + "/", ""));
      }
    }
    expect(offenders).toEqual([]);
  });

  it("forbids native window.confirm/alert and native select/datalist controls", () => {
    const offenders: string[] = [];
    const forbidden = [
      /\bwindow\.confirm\s*\(/,
      /\bwindow\.alert\s*\(/,
      /<select[\s>]/,
      /<datalist[\s>]/,
    ];
    for (const file of files) {
      const content = readFileSync(file, "utf8");
      for (const re of forbidden) {
        if (re.test(content)) {
          offenders.push(`${file.replace(SRC_ROOT + "/", "")} matched ${re}`);
        }
      }
    }
    expect(offenders).toEqual([]);
  });
});
