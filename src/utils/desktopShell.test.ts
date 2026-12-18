import test from 'node:test';
import assert from 'node:assert/strict';
import { isDesktopShellRuntime, shouldPromptBeforeUnload } from './desktopShell';

test('isDesktopShellRuntime detects Electron and Tauri environments accurately', () => {
  assert.equal(
    isDesktopShellRuntime({ userAgent: 'Mozilla/5.0 Chrome/130.0 Electron/34.3.0 Safari/537.36' }),
    true
  );
  assert.equal(
    isDesktopShellRuntime({ userAgent: 'Mozilla/5.0 Tauri/2.0', hasTauriInternals: false }),
    true
  );
  assert.equal(
    isDesktopShellRuntime({ userAgent: 'Mozilla/5.0 Safari/605.1', hasTauriInternals: true }),
    true
  );
  assert.equal(
    isDesktopShellRuntime({ userAgent: 'Mozilla/5.0 Safari/605.1', hasElectronFlag: true }),
    true
  );
  assert.equal(
    isDesktopShellRuntime({
      userAgent: 'Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 Chrome/130.0 Safari/537.36',
      hasTauriInternals: false,
      hasElectronFlag: false,
    }),
    false
  );
});

test('shouldPromptBeforeUnload skips blocking unload in desktop shells and external previews', () => {
  assert.equal(
    shouldPromptBeforeUnload({
      isExternalPreviewWindow: false,
      dirtyCount: 2,
      isDesktopShell: true,
    }),
    false
  );
  assert.equal(
    shouldPromptBeforeUnload({
      isExternalPreviewWindow: true,
      dirtyCount: 2,
      isDesktopShell: false,
    }),
    false
  );
  assert.equal(
    shouldPromptBeforeUnload({
      isExternalPreviewWindow: false,
      dirtyCount: 0,
      isDesktopShell: false,
    }),
    false
  );
  assert.equal(
    shouldPromptBeforeUnload({
      isExternalPreviewWindow: false,
      dirtyCount: 1,
      isDesktopShell: false,
    }),
    true
  );
});
