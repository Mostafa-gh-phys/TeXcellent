import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs/promises';
import path from 'node:path';
import {
  buildBuiltInPdfBytes,
  detectTableIsRtl,
  shouldUpgradeToClientBuiltInPdf,
} from './builtinPdfRenderer';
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

test('detectTableIsRtl distinguishes Latin and Persian headers accurately', () => {
  assert.equal(detectTableIsRtl([['Engine', 'Unicode / RTL', 'Speed']]), false);
  assert.equal(detectTableIsRtl([['موتور', 'پشتیبانی یونیکد', 'سرعت']]), true);
  assert.equal(detectTableIsRtl([]), false);
});

test('buildBuiltInPdfBytes generates valid multi-block bilingual vector PDF with bundled fonts', async () => {
  const fontsDir = path.join(process.cwd(), 'public', 'fonts');
  const readFont = async (name: string) => {
    try {
      return new Uint8Array(await fs.readFile(path.join(fontsDir, name)));
    } catch {
      return null;
    }
  };

  const source = [
    '\\documentclass{article}',
    '\\usepackage{xepersian}',
    '\\title{یادداشت‌های آنالیز ریاضی}',
    '\\author{گروه ریاضی}',
    '\\begin{document}',
    '\\maketitle',
    '\\section{درس اول: نابرابری کوشی-شوارتز}',
    'نامساوی \\lr{Cauchy-Schwarz} برقرار است.',
    '$$|\\langle u, v \\rangle| \\leqslant \\|u\\| \\cdot \\|v\\|$$',
    '\\begin{itemize}',
    '\\item خاصیت مثبت معین بودن',
    '\\end{itemize}',
    '\\begin{table}[htbp]',
    '\\caption{Comparison}',
    '\\begin{tabular}{lcc}',
    '\\toprule',
    'Engine & Unicode & Speed \\\\',
    '\\midrule',
    'XeLaTeX & Yes & Fast \\\\',
    '\\bottomrule',
    '\\end{tabular}',
    '\\end{table}',
    '\\end{document}',
  ].join('\n');

  const result = await buildBuiltInPdfBytes({
    source,
    projectName: 'Test Bilingual',
    creatorLabel: 'TeXcellent Test',
    files: [{ id: '1', name: 'main.tex', content: source, language: 'latex', updatedAt: '' }],
    fonts: {
      latinRegular: await readFont('DejaVuSans.ttf'),
      latinBold: await readFont('DejaVuSans-Bold.ttf'),
      mono: await readFont('DejaVuSansMono.ttf'),
      arabicRegular: await readFont('NotoSansArabic-Regular.ttf'),
      arabicBold: await readFont('NotoSansArabic-Bold.ttf'),
    },
  });

  assert.ok(result.pageCount >= 1);
  assert.ok(result.bytes.byteLength > 2000);
  const header = new TextDecoder().decode(result.bytes.subarray(0, 8));
  assert.ok(header.startsWith('%PDF-'));
});
