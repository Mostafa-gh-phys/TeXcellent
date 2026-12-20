import test from 'node:test';
import assert from 'node:assert/strict';
import { ProjectFile } from '../types/latex';
import {
  clampPageNumber,
  computeAlignedCanvasMetrics,
  computeFitWidthScale,
  computeNextZoom,
  computeOptimalDprScale,
  findForwardSyncTarget,
  findSearchExcerptForSourceLine,
  findSourceLineForPdfText,
  isWebKitLinuxDesktop,
  stripLatexMarkup,
} from './pdfSync';

const SAMPLE_FILES: ProjectFile[] = [
  {
    id: 'main',
    name: 'main.tex',
    language: 'latex',
    updatedAt: '2026-11-20T00:00:00Z',
    content: [
      '\\documentclass{article}',
      '\\usepackage{xepersian}',
      '\\title{یادداشت‌های آنالیز ریاضی}',
      '\\begin{document}',
      '\\section{درس اول: نابرابری کوشی-شوارتز}',
      'در هر فضای ضرب داخلی نامساوی \\lr{Cauchy-Schwarz} برقرار است.',
      '\\section{Convergence Analysis}',
      'This theorem guarantees uniform convergence across intervals.',
      '\\end{document}',
    ].join('\n'),
  },
  {
    id: 'ch2',
    name: 'chapters/intro.tex',
    language: 'latex',
    updatedAt: '2026-11-20T00:00:00Z',
    content: [
      '\\section{Spectral Decomposition}',
      'Eigenvalues of compact self-adjoint operators are real.',
    ].join('\n'),
  },
];

test('stripLatexMarkup unwraps headings, formatting commands, and comments cleanly', () => {
  assert.equal(
    stripLatexMarkup('\\section{نابرابری \\textbf{کوشی}-شوارتز} % note'),
    'نابرابری کوشی-شوارتز'
  );
  assert.equal(
    stripLatexMarkup('In \\lr{Quantum Mechanics} $x^2$ holds.'),
    'In Quantum Mechanics x^2 holds.'
  );
});

test('findSourceLineForPdfText resolves English and Persian inverse sync lines and exact columns', () => {
  const persianHit = findSourceLineForPdfText('نابرابری کوشی-شوارتز', SAMPLE_FILES, 'main', 'کوشی');
  assert.ok(persianHit);
  assert.equal(persianHit.fileId, 'main');
  assert.equal(persianHit.line, 5);
  assert.ok(persianHit.col > 10);

  const inlineHit = findSourceLineForPdfText(
    'نامساوی Cauchy-Schwarz برقرار است',
    SAMPLE_FILES,
    'main',
    'Cauchy-Schwarz'
  );
  assert.ok(inlineHit);
  assert.equal(inlineHit.line, 6);
  const line6 = SAMPLE_FILES[0].content.split('\n')[5];
  assert.equal(line6.slice(inlineHit.col - 1, inlineHit.col - 1 + 6), 'Cauchy');

  const chapterHit = findSourceLineForPdfText('compact self-adjoint operators', SAMPLE_FILES, 'main', 'adjoint');
  assert.ok(chapterHit);
  assert.equal(chapterHit.fileId, 'ch2');
  assert.equal(chapterHit.line, 2);

  assert.equal(findSourceLineForPdfText('x', SAMPLE_FILES), null);
});

test('findForwardSyncTarget skips preamble boilerplate on click, allows title, and isolates clicked column phrase', () => {
  const src = SAMPLE_FILES[0].content;
  assert.equal(findForwardSyncTarget(src, 2, 5, { allowNeighborFallback: false }), null);

  const titleTarget = findForwardSyncTarget(src, 3, 12, { allowNeighborFallback: false });
  assert.ok(titleTarget);
  assert.match(titleTarget.lineExcerpt, /یادداشت/);

  const line6 = src.split('\n')[5];
  const cauchyCol = line6.indexOf('Cauchy-Schwarz') + 2;
  const bodyTarget = findForwardSyncTarget(src, 6, cauchyCol, { allowNeighborFallback: false });
  assert.ok(bodyTarget);
  assert.match(bodyTarget.anchorText, /Cauchy-Schwarz/);
  assert.equal(findSearchExcerptForSourceLine(src, 7), 'Convergence Analysis');
});

test('clampPageNumber, computeNextZoom, computeFitWidthScale, and computeOptimalDprScale stay bounded', () => {
  assert.equal(clampPageNumber(0, 5), 1);
  assert.equal(clampPageNumber(9, 5), 5);
  assert.equal(clampPageNumber(3, 5), 3);

  assert.equal(computeNextZoom(100, 15), 115);
  assert.equal(computeNextZoom(245, 20), 250);
  assert.equal(computeNextZoom(55, -20), 50);

  const fit = computeFitWidthScale(640, 595.28, 32);
  assert.ok(fit > 1.0 && fit < 1.1);

  assert.equal(computeOptimalDprScale(1, 600, 840), 2);
  assert.equal(computeOptimalDprScale(1.25, 600, 840), 2.5);
  assert.equal(computeOptimalDprScale(1.5, 600, 840), 3);
  assert.equal(computeOptimalDprScale(2, 600, 840), 4);

  // At 200%-250% zoom on HiDPI, snaps cleanly to exact 1:1 physical DPR (2.0) instead of fractional blur
  assert.equal(computeOptimalDprScale(2, 1400, 1980), 2);
  assert.equal(computeOptimalDprScale(1, 1720, 2433), 2);

  const scaleHuge = computeOptimalDprScale(2, 3000, 4200);
  assert.ok(scaleHuge >= 1 && scaleHuge <= 1.4);

  const aligned = computeAlignedCanvasMetrics(595.28, 841.89, 1.5);
  assert.equal(aligned.backingScale, 3);
  assert.equal(aligned.pixelWidth, Math.round(595.28 * 3));
  assert.equal(aligned.pixelHeight, Math.round(841.89 * 3));
  assert.ok(Math.abs(aligned.cssWidth * aligned.backingScale - aligned.pixelWidth) < 1e-6);
  assert.ok(Math.abs(aligned.cssHeight * aligned.backingScale - aligned.pixelHeight) < 1e-6);

  // WebKitGTK Linux detection & exact 1:1 physical DPR / 4096px texture cap
  assert.equal(
    isWebKitLinuxDesktop({
      userAgent: 'Mozilla/5.0 (X11; Ubuntu; Linux x86_64) AppleWebKit/605.1.15 (KHTML, like Gecko)',
      platform: 'Linux x86_64',
    }),
    true
  );
  assert.equal(
    isWebKitLinuxDesktop({
      userAgent: 'Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 Chrome/134.0.0.0 Safari/537.36',
      platform: 'Linux x86_64',
    }),
    false
  );
  const webkit1x = computeAlignedCanvasMetrics(600, 840, 1, {
    maxDimension: 4096,
    maxPixels: 12_000_000,
    oversampleOnLowDpr: false,
  });
  assert.equal(webkit1x.backingScale, 1);
  assert.equal(webkit1x.pixelWidth, 600);
  const webkit2xZoomed = computeAlignedCanvasMetrics(1600, 2260, 2, {
    maxDimension: 4096,
    maxPixels: 12_000_000,
    oversampleOnLowDpr: false,
  });
  assert.ok(webkit2xZoomed.pixelHeight <= 4096);
});
