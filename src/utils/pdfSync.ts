import { ProjectFile } from '../types/latex';

export interface InverseSyncMatch {
  fileId: string;
  fileName: string;
  line: number;
  col: number;
  score: number;
}

export interface ForwardSyncTarget {
  line: number;
  anchorText: string;
  lineExcerpt: string;
}

const HEADING_RE = /\\(?:part|chapter|section|subsection|subsubsection|paragraph|title|caption)\*?\{/i;
const PREAMBLE_RENDERED_RE = /\\(?:title|author|date|subtitle)\*?\{/i;

export function normalizeSyncText(text: string): string {
  return text
    .replace(/\u200c/g, ' ') // ZWNJ -> space tolerance
    .replace(/[\u064A\u0649]/g, '\u06CC') // Arabic Yeh -> Persian Yeh
    .replace(/\u0643/g, '\u06A9') // Arabic Kaf -> Persian Kaf
    .replace(/[\u064B-\u065F\u0670]/g, '') // Strip optional Arabic diacritics
    .replace(/[^\p{L}\p{N}\s]+/gu, ' ')
    .replace(/\s+/g, ' ')
    .trim()
    .toLowerCase();
}

export function stripLatexMarkup(line: string): string {
  // Strip unescaped LaTeX comments
  let cleaned = line
    .replace(/(^|[^\\])%.*$/, '$1')
    .replace(/\\(?:begin|end)\{[^}]*\}(?:\[[^\]]*\])?/g, ' ')
    .replace(/\\(?:label|ref|eqref|cite|usepackage|documentclass|pagestyle|bibliography|bibliographystyle|input|include)\b(?:\[[^\]]*\])?\{[^}]*\}/g, ' ');

  const INLINE_CMD_RE = /\\(?:textbf|textit|emph|texttt|textrm|underline|lr|rl|text)\*?\{([^{}]*)\}/g;
  const BLOCK_CMD_RE = /\\(?:section|subsection|subsubsection|chapter|part|title|author|caption)\*?\{([^{}]*)\}/g;

  for (let pass = 0; pass < 3; pass++) {
    const next = cleaned.replace(INLINE_CMD_RE, '$1').replace(BLOCK_CMD_RE, ' $1 ');
    if (next === cleaned) break;
    cleaned = next;
  }

  return cleaned
    .replace(/\\[a-zA-Z@]+\*?/g, ' ')
    .replace(/[{}$$\[\]\\~&]/g, ' ')
    .replace(/\s+/g, ' ')
    .trim();
}

function normalizeForRawLookup(s: string): string {
  return s
    .replace(/[\u064A\u0649]/g, '\u06CC')
    .replace(/\u0643/g, '\u06A9')
    .toLowerCase();
}

function findColumnInRawLine(
  rawLine: string,
  clickedWord: string | undefined,
  queryTokens: string[]
): number {
  const normRaw = normalizeForRawLookup(rawLine);

  const candidates: string[] = [];
  if (clickedWord) {
    const cwNorm = normalizeSyncText(clickedWord);
    if (cwNorm.length >= 2) {
      candidates.push(...cwNorm.split(' ').filter((w) => w.length >= 2));
    }
  }
  const sortedTokens = [...queryTokens].sort((a, b) => b.length - a.length);
  for (const tok of sortedTokens) {
    if (!candidates.includes(tok)) candidates.push(tok);
  }

  for (const cand of candidates) {
    const idx = normRaw.indexOf(cand);
    if (idx !== -1) {
      return idx + 1;
    }
  }

  // Fallback: start of text content inside command brace or first non-whitespace char
  const braceIdx = rawLine.indexOf('{');
  if (braceIdx !== -1 && braceIdx + 1 < rawLine.length) {
    return braceIdx + 2;
  }
  const firstNonSpace = rawLine.search(/\S/);
  return firstNonSpace !== -1 ? firstNonSpace + 1 : 1;
}

export function findSourceLineForPdfText(
  clickedText: string,
  files: ProjectFile[],
  activeFileId?: string,
  clickedWord?: string
): InverseSyncMatch | null {
  const normQuery = normalizeSyncText(clickedText);
  if (!normQuery || normQuery.length < 2) return null;

  const queryTokens = normQuery.split(' ').filter((t) => t.length >= 2);
  let best: InverseSyncMatch | null = null;
  let bestRawLine = '';

  for (const file of files) {
    if (file.language === 'asset' || !/\.(tex|ltx|sty|cls)$/i.test(file.name)) continue;
    const lines = file.content.split(/\r?\n/);

    for (let i = 0; i < lines.length; i++) {
      const rawLine = lines[i];
      const stripped = normalizeSyncText(stripLatexMarkup(rawLine));
      if (!stripped) continue;

      let score = 0;
      if (normQuery.length >= 4 && stripped.includes(normQuery)) {
        score += 120 + normQuery.length;
      } else if (stripped.length >= 4 && normQuery.includes(stripped)) {
        score += 90 + stripped.length;
      }

      if (queryTokens.length > 0) {
        let matched = 0;
        for (const tok of queryTokens) {
          if (stripped.includes(tok)) matched += 1;
        }
        if (matched > 0) {
          score += (matched / queryTokens.length) * 60 + matched * 8;
        }
      }

      if (score <= 0) continue;

      if (HEADING_RE.test(rawLine)) score += 12;
      if (file.id === activeFileId) score += 6;

      if (!best || score > best.score) {
        bestRawLine = rawLine;
        best = {
          fileId: file.id,
          fileName: file.name,
          line: i + 1,
          col: 1,
          score,
        };
      }
    }
  }

  if (!best || best.score < 25) return null;
  best.col = findColumnInRawLine(bestRawLine, clickedWord, queryTokens);
  return best;
}

function extractAnchorAroundColumn(rawLine: string, col?: number): string {
  if (!col || col <= 0 || rawLine.length === 0) return '';
  const idx = Math.max(0, Math.min(rawLine.length - 1, col - 1));

  // If clicked inside a LaTeX macro name like \textbf, expand forward to include its {content}
  let start = idx;
  let end = idx;
  while (start > 0 && !/[\s{}$]/.test(rawLine[start - 1])) start--;
  while (end < rawLine.length && !/[\s}$]/.test(rawLine[end])) end++;

  // Also grab a small surrounding window (±18 chars expanded to word boundaries) for phrase uniqueness
  let winStart = Math.max(0, idx - 16);
  let winEnd = Math.min(rawLine.length, idx + 20);
  while (winStart > 0 && /\S/.test(rawLine[winStart - 1])) winStart--;
  while (winEnd < rawLine.length && /\S/.test(rawLine[winEnd])) winEnd++;

  const localRaw = rawLine.slice(Math.min(start, winStart), Math.max(end, winEnd));
  const cleanedLocal = stripLatexMarkup(localRaw).replace(/\s+/g, ' ').trim();
  if (cleanedLocal.length >= 2) {
    return cleanedLocal.split(' ').slice(0, 4).join(' ');
  }
  return '';
}

export function findForwardSyncTarget(
  sourceContent: string,
  lineNumber: number,
  col?: number,
  options?: { allowNeighborFallback?: boolean }
): ForwardSyncTarget | null {
  const lines = sourceContent.split(/\r?\n/);
  if (lines.length === 0) return null;

  const beginDocIdx = lines.findIndex((l) => /\\begin\s*\{document\}/.test(l));
  const lineIdx = Math.max(0, Math.min(lines.length - 1, lineNumber - 1));
  const allowNeighborFallback = options?.allowNeighborFallback ?? false;

  const isClickableSourceLine = (idx: number): boolean => {
    const raw = lines[idx];
    if (beginDocIdx !== -1 && idx < beginDocIdx) {
      return PREAMBLE_RENDERED_RE.test(raw);
    }
    return true;
  };

  if (!allowNeighborFallback) {
    if (!isClickableSourceLine(lineIdx)) return null;
    const raw = lines[lineIdx];
    const clean = stripLatexMarkup(raw).replace(/\s+/g, ' ').trim();
    if (clean.length < 2) return null;
    const words = clean.split(' ').filter(Boolean);
    const lineExcerpt = words.slice(0, 8).join(' ');
    const anchorText = extractAnchorAroundColumn(raw, col) || words.slice(0, 4).join(' ');
    return { line: lineIdx + 1, anchorText, lineExcerpt };
  }

  const candidateOffsets = [0, 1, -1, 2, -2, 3, -3];
  for (const offset of candidateOffsets) {
    const idx = lineIdx + offset;
    if (idx < 0 || idx >= lines.length) continue;
    if (!isClickableSourceLine(idx)) continue;
    const raw = lines[idx];
    const clean = stripLatexMarkup(raw).replace(/\s+/g, ' ').trim();
    if (clean.length >= 3) {
      const words = clean.split(' ').filter(Boolean);
      const lineExcerpt = words.slice(0, 8).join(' ');
      const anchorText =
        (offset === 0 ? extractAnchorAroundColumn(raw, col) : '') || words.slice(0, 4).join(' ');
      return { line: idx + 1, anchorText, lineExcerpt };
    }
  }

  return null;
}

export function findSearchExcerptForSourceLine(sourceContent: string, lineNumber: number): string {
  const target = findForwardSyncTarget(sourceContent, lineNumber, undefined, {
    allowNeighborFallback: true,
  });
  return target ? target.lineExcerpt : '';
}

export function clampPageNumber(page: number, numPages: number): number {
  if (!Number.isFinite(numPages) || numPages <= 0) return 1;
  if (!Number.isFinite(page) || page < 1) return 1;
  return Math.min(Math.floor(numPages), Math.floor(page));
}

export function computeNextZoom(
  currentZoom: number,
  delta: number,
  minZoom = 50,
  maxZoom = 250
): number {
  return Math.min(maxZoom, Math.max(minZoom, Math.round(currentZoom + delta)));
}

export function computeFitWidthScale(
  containerWidth: number,
  unscaledPageWidth: number,
  paddingPx = 32
): number {
  if (!Number.isFinite(containerWidth) || !Number.isFinite(unscaledPageWidth) || unscaledPageWidth <= 0) {
    return 1;
  }
  const availableWidth = Math.max(240, containerWidth - paddingPx);
  return Math.min(2.4, Math.max(0.45, availableWidth / unscaledPageWidth));
}

export interface AlignedCanvasMetrics {
  backingScale: number;
  pixelWidth: number;
  pixelHeight: number;
  cssWidth: number;
  cssHeight: number;
}

export interface CanvasScaleOptions {
  maxDimension?: number;
  maxPixels?: number;
  oversampleOnLowDpr?: boolean;
}

export function isWebKitLinuxDesktop(
  env?: { userAgent?: string; platform?: string }
): boolean {
  const ua = env?.userAgent ?? (typeof navigator !== 'undefined' ? navigator.userAgent || '' : '');
  const plat = env?.platform ?? (typeof navigator !== 'undefined' ? navigator.platform || '' : '');
  return (
    /Linux/i.test(`${plat} ${ua}`) &&
    /AppleWebKit/i.test(ua) &&
    !/Chrome|Chromium|Edg/i.test(ua)
  );
}

export function computeOptimalDprScale(
  dpr: number,
  cssWidth: number,
  cssHeight: number,
  maxDimensionOrOptions: number | CanvasScaleOptions = 8192,
  maxPixelsArg = 24_000_000
): number {
  const opts: CanvasScaleOptions =
    typeof maxDimensionOrOptions === 'object'
      ? maxDimensionOrOptions
      : { maxDimension: maxDimensionOrOptions, maxPixels: maxPixelsArg };
  const maxDimension = opts.maxDimension ?? 8192;
  const maxPixels = opts.maxPixels ?? 24_000_000;
  const oversampleOnLowDpr = opts.oversampleOnLowDpr ?? true;

  const safeDpr = Number.isFinite(dpr) && dpr > 0 ? Math.min(4, dpr) : 1;
  const safeW = Math.max(1, cssWidth);
  const safeH = Math.max(1, cssHeight);
  const maxDimSide = Math.max(safeW, safeH);
  const area = safeW * safeH;

  const fitsLimits = (s: number): boolean =>
    safeW * s <= maxDimension && safeH * s <= maxDimension && area * s * s <= maxPixels;

  if (oversampleOnLowDpr) {
    // Prefer exact 2× physical pixel supersampling (2.0 on 1×, 2.5 on 1.25×, 3.0 on 1.5×, 4.0 on 2×)
    // on Chromium/Skia renderers with Lanczos downsampling.
    const doublePhysical = Number((safeDpr * 2).toFixed(2));
    if (fitsLimits(doublePhysical)) {
      return Math.max(1, doublePhysical);
    }
  }

  // Exact 1:1 physical device pixel mapping prevents Cairo/WebKitGTK bilinear blur
  // when 2x backing canvases are downsampled on 1x displays and avoids >4096px GPU limits.
  const exactPhysical = Math.max(1, Number(safeDpr.toFixed(2)));
  if (fitsLimits(exactPhysical)) {
    return exactPhysical;
  }

  // Last-resort clamp for exceptionally large poster pages to prevent GPU/RAM exhaustion.
  let clamped = exactPhysical;
  if (maxDimSide * clamped > maxDimension) {
    clamped = Math.min(clamped, maxDimension / maxDimSide);
  }
  if (area * clamped * clamped > maxPixels) {
    clamped = Math.min(clamped, Math.sqrt(maxPixels / area));
  }
  return Math.max(1, Number(clamped.toFixed(2)));
}

export function computeAlignedCanvasMetrics(
  viewportWidth: number,
  viewportHeight: number,
  dpr: number,
  maxDimensionOrOptions: number | CanvasScaleOptions = 8192,
  maxPixelsArg = 24_000_000
): AlignedCanvasMetrics {
  const safeW = Math.max(1, viewportWidth);
  const safeH = Math.max(1, viewportHeight);
  const backingScale = computeOptimalDprScale(
    dpr,
    safeW,
    safeH,
    maxDimensionOrOptions,
    maxPixelsArg
  );
  const pixelWidth = Math.max(1, Math.round(safeW * backingScale));
  const pixelHeight = Math.max(1, Math.round(safeH * backingScale));
  return {
    backingScale,
    pixelWidth,
    pixelHeight,
    cssWidth: pixelWidth / backingScale,
    cssHeight: pixelHeight / backingScale,
  };
}

