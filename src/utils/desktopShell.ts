/**
 * Detects whether the frontend is running inside a packaged desktop shell
 * (Electron or Tauri) where `beforeunload.preventDefault()` silently blocks
 * closing the native window instead of showing a browser confirmation prompt.
 */
export function isDesktopShellRuntime(env?: {
  userAgent?: string;
  hasTauriInternals?: boolean;
  hasElectronFlag?: boolean;
}): boolean {
  const ua =
    env?.userAgent !== undefined
      ? env.userAgent
      : typeof navigator !== 'undefined'
        ? navigator.userAgent || ''
        : '';
  const hasTauri =
    env?.hasTauriInternals !== undefined
      ? env.hasTauriInternals
      : typeof window !== 'undefined' &&
        ('__TAURI_INTERNALS__' in window || '__TAURI__' in window);
  const hasElectron =
    env?.hasElectronFlag !== undefined
      ? env.hasElectronFlag
      : typeof window !== 'undefined' && '__TEXCELLENT_DESKTOP__' in window;

  return hasTauri || hasElectron || /\b(?:Electron|Tauri)\b/i.test(ua);
}

export function isTauriShellRuntime(env?: {
  userAgent?: string;
  hasTauriInternals?: boolean;
}): boolean {
  const ua =
    env?.userAgent !== undefined
      ? env.userAgent
      : typeof navigator !== 'undefined'
        ? navigator.userAgent || ''
        : '';
  const hasTauri =
    env?.hasTauriInternals !== undefined
      ? env.hasTauriInternals
      : typeof window !== 'undefined' &&
        ('__TAURI_INTERNALS__' in window || '__TAURI__' in window);
  return hasTauri || /\bTauri\b/i.test(ua);
}

/**
 * Only browser tabs should block unload via `beforeunload.preventDefault()`.
 * Desktop shells auto-persist workspace state to localStorage on change/pagehide
 * and must always allow closing the window cleanly.
 */
export function shouldPromptBeforeUnload(params: {
  isExternalPreviewWindow: boolean;
  dirtyCount: number;
  isDesktopShell: boolean;
}): boolean {
  if (params.isExternalPreviewWindow) return false;
  if (params.isDesktopShell) return false;
  return params.dirtyCount > 0;
}
