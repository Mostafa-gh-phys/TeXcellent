import test from 'node:test';
import assert from 'node:assert/strict';
import { resolveTauriReleaseMetadata, updateCargoTomlVersion } from '../../scripts/tauri-version-lib.mjs';

test('resolveTauriReleaseMetadata produces non-colliding -tauri tag and semver version', () => {
  assert.deepEqual(resolveTauriReleaseMetadata('v1.2.3'), {
    rawTag: 'v1.2.3',
    safeTag: 'v1.2.3',
    tauriTag: 'v1.2.3-tauri',
    appVersion: '1.2.3',
  });
  assert.equal(resolveTauriReleaseMetadata('v2.0.0-tauri').tauriTag, 'v2.0.0-tauri');
  assert.equal(resolveTauriReleaseMetadata('v2.0.0-tauri').appVersion, '2.0.0-tauri');
});

test('updateCargoTomlVersion only updates [package] version and preserves dependency versions', () => {
  const input = [
    '[package]',
    'name = "texcellent"',
    'version = "1.0.0"',
    'edition = "2021"',
    '',
    '[dependencies]',
    'tauri = { version = "2", features = [] }',
    'axum = { version = "0.7" }',
  ].join('\n');

  const out = updateCargoTomlVersion(input, '1.4.2');
  assert.match(out, /\[package\][\s\S]*version = "1\.4\.2"/);
  assert.match(out, /tauri = \{ version = "2"/);
  assert.match(out, /axum = \{ version = "0\.7"/);
});
