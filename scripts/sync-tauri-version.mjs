import fs from 'node:fs';
import path from 'node:path';
import { resolveTauriReleaseMetadata, updateCargoTomlVersion } from './tauri-version-lib.mjs';

const rootDir = process.cwd();
const meta = resolveTauriReleaseMetadata(process.env.RELEASE_TAG);

const tauriConfPath = path.join(rootDir, 'src-tauri', 'tauri.conf.json');
const cargoTomlPath = path.join(rootDir, 'src-tauri', 'Cargo.toml');

const tauriConf = JSON.parse(fs.readFileSync(tauriConfPath, 'utf8'));
tauriConf.version = meta.appVersion;
fs.writeFileSync(tauriConfPath, `${JSON.stringify(tauriConf, null, 2)}\n`, 'utf8');

const cargoToml = fs.readFileSync(cargoTomlPath, 'utf8');
const nextCargoToml = updateCargoTomlVersion(cargoToml, meta.appVersion);
fs.writeFileSync(cargoTomlPath, nextCargoToml.endsWith('\n') ? nextCargoToml : `${nextCargoToml}\n`, 'utf8');

console.log(
  `[sync-tauri-version] Updated Tauri & Cargo version=${meta.appVersion} (releaseTag=${meta.tauriTag})`
);
