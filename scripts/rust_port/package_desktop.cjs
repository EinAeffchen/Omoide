// Structured API avoids cargo-packager's Windows --config file-path bug.
const fs = require('node:fs');
const path = require('node:path');
const [modulePath, configPath] = process.argv.slice(2);
require(path.resolve(modulePath)).packageApp(
  JSON.parse(fs.readFileSync(configPath, 'utf8')),
).catch(error => { console.error(error); process.exitCode = 1; });
