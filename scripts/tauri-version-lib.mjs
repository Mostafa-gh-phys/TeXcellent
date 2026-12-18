import { resolveReleaseTagMetadata } from './release-tag-lib.mjs';

/**
 * Resolve version and Cargo/Tauri release metadata from a tag such as "v1.2.0" or "v1.2.0-tauri".
 * @param {string | undefined | null} rawTag
 */
export function resolveTauriReleaseMetadata(rawTag) {
  const base = resolveReleaseTagMetadata(rawTag);
  const tauriTag = /-tauri$/i.test(base.safeTag) ? base.safeTag : `${base.safeTag}-tauri`;
  return {
    rawTag: base.rawTag,
    safeTag: base.safeTag,
    tauriTag,
    appVersion: base.appVersion,
  };
}

/**
 * Update the top-level `[package]` version inside a Cargo.toml string without disturbing dependency versions.
 * @param {string} cargoToml
 * @param {string} nextVersion
 * @returns {string}
 */
export function updateCargoTomlVersion(cargoToml, nextVersion) {
  let inPackage = false;
  let updated = false;
  return cargoToml
    .split(/\r?\n/)
    .map((line) => {
      const trimmed = line.trim();
      if (trimmed.startsWith('[') && trimmed.endsWith(']')) {
        inPackage = trimmed === '[package]';
        return line;
      }
      if (inPackage && !updated && /^version\s*=\s*"[^"]*"/.test(trimmed)) {
        updated = true;
        return `version = "${nextVersion}"`;
      }
      return line;
    })
    .join('\n');
}
