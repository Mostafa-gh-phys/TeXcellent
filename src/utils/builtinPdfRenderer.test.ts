import test from 'node:test';
import assert from 'node:assert/strict';
import { shouldUpgradeToClientBuiltInPdf } from './builtinPdfRenderer';
import { isTauriShellRuntime } from './desktopShell';

test('shouldUpgradeToClientBuiltInPdf upgrades only Rust built-in fallback results', () => {
  assert.equal(
    shouldUpgradeToClientBuiltInPdf({
      success: true,
      backendType: 'built-in-typesetter',
      distributionLabel: 'Built-in Typesetter (Rust)',
    }),
    true
  );
  assert.equal(
    shouldUpgradeToClientBuiltInPdf({
      success: true,
      backendType: 'built-in-typesetter',
      distributionLabel: 'Built-in Typesetter',
    }),
    false
  );
  assert.equal(
    shouldUpgradeToClientBuiltInPdf({
      success: true,
      backendType: 'native-binary',
      distributionLabel: 'TeX Live (xelatex)',
    }),
    false
  );
  assert.equal(
    shouldUpgradeToClientBuiltInPdf({
      success: false,
      backendType: 'built-in-typesetter',
      distributionLabel: 'Built-in Typesetter (Rust)',
    }),
    false
  );
});

test('isTauriShellRuntime detects Tauri globals and user agent cleanly', () => {
  assert.equal(isTauriShellRuntime({ hasTauriInternals: true, userAgent: 'Mozilla/5.0' }), true);
  assert.equal(isTauriShellRuntime({ hasTauriInternals: false, userAgent: 'TeXcellent Tauri/2' }), true);
  assert.equal(isTauriShellRuntime({ hasTauriInternals: false, userAgent: 'Mozilla/5.0 Chrome/130' }), false);
});
