// Uses the existing Vite/esbuild dependency; no separate test framework.
import { build } from "esbuild";
import { mkdtemp, rm, rmdir } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";

const directory = await mkdtemp(join(tmpdir(), "omoide-frontend-tests-"));
const outfile = join(directory, "tagging.test.cjs");
try {
  await build({
    entryPoints: [fileURLToPath(new URL("./tagging.test.tsx", import.meta.url))],
    outfile,
    bundle: true,
    platform: "node",
    format: "cjs",
    define: {
      "import.meta.env": JSON.stringify({ DEV: false, VITE_API_BASE_URL: "" }),
      "process.env.NODE_ENV": JSON.stringify("production"),
    },
  });
  const result = spawnSync(process.execPath, ["--test", outfile], { stdio: "inherit" });
  process.exitCode = result.status ?? 1;
} finally {
  await rm(outfile, { force: true });
  await rmdir(directory);
}
