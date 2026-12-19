import { PDFDocument, PDFFont, StandardFonts, rgb } from 'pdf-lib';
import fontkit from '@pdf-lib/fontkit';
import type { CompilerMode, ProjectFile } from '../types/latex';
import { inlineProjectInputs, parseLatexDocument } from './latexParser';
import { latexMathToUnicode, splitBidiRunsForFontkit } from './pdfTextShaper';

const RTL_CHAR_RE = /[\u0600-\u06FF\u0750-\u077F\u08A0-\u08FF\uFB50-\uFDFF\uFE70-\uFEFF]/;

const cachedFontBytes = new Map<string, Uint8Array | null>();

function toWinAnsiSafe(text: string): string {
  return text
    .replace(/[\u0600-\u06FF\u0750-\u077F\u08A0-\u08FF\uFB50-\uFDFF\uFE70-\uFEFF]/g, '?')
    .replace(/[^\x20-\x7E\xA0-\xFF]/g, ' ');
}

function decodeBase64ToBytes(b64: string): Uint8Array {
  const clean = b64.includes(',') ? b64.split(',').pop() || '' : b64;
  const bin = atob(clean);
  const out = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) {
    out[i] = bin.charCodeAt(i);
  }
  return out;
}

function wrapTextByWidth(
  text: string,
  maxWidth: number,
  measure: (sample: string) => number
): string[] {
  const words = text.split(/\s+/).filter(Boolean);
  const lines: string[] = [];
  let current = '';
  for (const w of words) {
    const next = current ? `${current} ${w}` : w;
    if (!current || measure(next) <= maxWidth) {
      current = next;
    } else {
      lines.push(current);
      current = w;
    }
  }
  if (current) lines.push(current);
  return lines.length ? lines : [''];
}

async function fetchFirstAvailableFont(urls: string[]): Promise<Uint8Array | null> {
  for (const url of urls) {
    if (cachedFontBytes.has(url)) {
      const hit = cachedFontBytes.get(url);
      if (hit) return hit;
      continue;
    }
    try {
      const res = await fetch(url, { cache: 'force-cache' });
      if (!res.ok) {
        cachedFontBytes.set(url, null);
        continue;
      }
      const contentType = (res.headers.get('content-type') || '').toLowerCase();
      if (contentType.includes('text/html')) {
        cachedFontBytes.set(url, null);
        continue;
      }
      const buf = new Uint8Array(await res.arrayBuffer());
      if (buf.byteLength < 1024) {
        cachedFontBytes.set(url, null);
        continue;
      }
      cachedFontBytes.set(url, buf);
      return buf;
    } catch {
      cachedFontBytes.set(url, null);
    }
  }
  return null;
}

function getBaseName(filePath: string): string {
  const norm = filePath.replace(/\\/g, '/');
  return norm.split('/').pop() || norm;
}

export function shouldUpgradeToClientBuiltInPdf(result: {
  backendType?: string;
  distributionLabel?: string;
  success?: boolean;
}): boolean {
  if (!result.success) return false;
  if (result.backendType !== 'built-in-typesetter') return false;
  return /rust/i.test(result.distributionLabel || '');
}

export interface BuiltInPdfResult {
  bytes: Uint8Array;
  blobUrl: string;
  pageCount: number;
}

/**
 * Full browser/webview built-in LaTeX PDF typesetter matching server.ts output:
 * embeds real Unicode TrueType fonts (Latin, Greek, Math, Persian/Arabic RTL)
 * via pdf-lib + fontkit so Rust/Tauri produces crisp bilingual vector PDFs even
 * when no local TeX Live or MiKTeX installation is present.
 */
export async function renderBuiltInPdfClientSide(params: {
  source: string;
  projectName: string;
  mode: CompilerMode;
  files: ProjectFile[];
  mainFileName?: string;
}): Promise<BuiltInPdfResult> {
  const inlinedSource = inlineProjectInputs(params.source, params.files);
  const parsed = parseLatexDocument(inlinedSource);
  const pdfDoc = await PDFDocument.create();
  pdfDoc.registerFontkit(fontkit);

  pdfDoc.setTitle((parsed.title || params.projectName || 'TeXcellent Document').slice(0, 120));
  pdfDoc.setAuthor((parsed.author || 'TeXcellent').slice(0, 120));
  pdfDoc.setCreator(`TeXcellent (Built-in Typesetter / ${params.mode})`);

  const [latinRegularBytes, latinBoldBytes, monoBytes, arabicRegularBytes, arabicBoldBytes] =
    await Promise.all([
      fetchFirstAvailableFont(['/fonts/DejaVuSans.ttf', '/api/fonts/DejaVuSans.ttf']),
      fetchFirstAvailableFont(['/fonts/DejaVuSans-Bold.ttf', '/api/fonts/DejaVuSans-Bold.ttf']),
      fetchFirstAvailableFont(['/fonts/DejaVuSansMono.ttf', '/api/fonts/DejaVuSansMono.ttf']),
      fetchFirstAvailableFont([
        '/fonts/NotoSansArabic-Regular.ttf',
        '/api/fonts/NotoSansArabic-Regular.ttf',
        '/fonts/DejaVuSans.ttf',
      ]),
      fetchFirstAvailableFont([
        '/fonts/NotoSansArabic-Bold.ttf',
        '/api/fonts/NotoSansArabic-Bold.ttf',
        '/fonts/DejaVuSans-Bold.ttf',
      ]),
    ]);

  const hasUnicodeFont = Boolean(latinRegularBytes);
  const fontRegular: PDFFont = latinRegularBytes
    ? await pdfDoc.embedFont(latinRegularBytes)
    : await pdfDoc.embedFont(StandardFonts.TimesRoman);
  const fontBold: PDFFont = latinBoldBytes
    ? await pdfDoc.embedFont(latinBoldBytes)
    : hasUnicodeFont
      ? fontRegular
      : await pdfDoc.embedFont(StandardFonts.TimesRomanBold);
  const fontMono: PDFFont = monoBytes
    ? await pdfDoc.embedFont(monoBytes)
    : hasUnicodeFont
      ? fontRegular
      : await pdfDoc.embedFont(StandardFonts.Courier);
  const fontRtlRegular: PDFFont = arabicRegularBytes
    ? await pdfDoc.embedFont(arabicRegularBytes)
    : fontRegular;
  const fontRtlBold: PDFFont = arabicBoldBytes
    ? await pdfDoc.embedFont(arabicBoldBytes)
    : fontRtlRegular;

  const PAGE_W = 595.28; // A4 width
  const PAGE_H = 841.89; // A4 height
  const MARGIN = 54;
  const MAX_WIDTH = PAGE_W - MARGIN * 2;

  let page = pdfDoc.addPage([PAGE_W, PAGE_H]);
  let y = PAGE_H - MARGIN;

  const ensureSpace = (needed: number) => {
    if (y - needed < MARGIN) {
      page = pdfDoc.addPage([PAGE_W, PAGE_H]);
      y = PAGE_H - MARGIN;
    }
  };

  const prepareRuns = (
    raw: string,
    bold: boolean,
    rtlHint: boolean,
    mono: boolean
  ): { runs: Array<{ text: string; font: PDFFont }>; isRtl: boolean } => {
    const clean = latexMathToUnicode(raw);
    if (mono) {
      return {
        runs: [{ text: hasUnicodeFont ? clean : toWinAnsiSafe(clean), font: fontMono }],
        isRtl: false,
      };
    }
    const hasRtl = RTL_CHAR_RE.test(clean);
    if (!hasUnicodeFont) {
      return {
        runs: [{ text: toWinAnsiSafe(clean), font: bold ? fontBold : fontRegular }],
        isRtl: false,
      };
    }
    if (hasRtl) {
      const bidiRuns = splitBidiRunsForFontkit(clean, rtlHint || hasRtl);
      return {
        runs: bidiRuns.map((r) => ({
          text: r.text,
          font: r.isRtl
            ? bold
              ? fontRtlBold
              : fontRtlRegular
            : bold
              ? fontBold
              : fontRegular,
        })),
        isRtl: rtlHint || hasRtl,
      };
    }
    return {
      runs: [{ text: clean, font: bold ? fontBold : fontRegular }],
      isRtl: false,
    };
  };

  const measurePreparedRuns = (
    runs: Array<{ text: string; font: PDFFont }>,
    size: number
  ): number => {
    let total = 0;
    for (const run of runs) {
      try {
        total += run.font.widthOfTextAtSize(run.text, size);
      } catch {
        total += fontRegular.widthOfTextAtSize(toWinAnsiSafe(run.text), size);
      }
    }
    return total;
  };

  const drawTextParagraph = (
    raw: string,
    opts: {
      size?: number;
      bold?: boolean;
      mono?: boolean;
      rtl?: boolean;
      align?: 'auto' | 'center';
      indent?: number;
      color?: ReturnType<typeof rgb>;
      lineHeight?: number;
    } = {}
  ) => {
    const size = opts.size ?? 10.5;
    const bold = opts.bold ?? false;
    const mono = opts.mono ?? false;
    const indent = opts.indent ?? 0;
    const color = opts.color ?? rgb(0.12, 0.14, 0.17);
    const lineHeight = opts.lineHeight ?? Math.round(size * 1.48);
    const rtlHint = opts.rtl ?? RTL_CHAR_RE.test(raw);
    const clean = latexMathToUnicode(raw);

    const measureLogical = (sample: string) => {
      try {
        const prepared = prepareRuns(sample, bold, rtlHint, mono);
        return measurePreparedRuns(prepared.runs, size);
      } catch {
        return sample.length * size * 0.52;
      }
    };

    const lines = wrapTextByWidth(clean, Math.max(120, MAX_WIDTH - indent), measureLogical);
    for (const line of lines) {
      ensureSpace(lineHeight + 2);
      const prepared = prepareRuns(line, bold, rtlHint, mono);
      const totalWidth = measurePreparedRuns(prepared.runs, size);

      let cursorX =
        opts.align === 'center'
          ? Math.max(MARGIN, (PAGE_W - totalWidth) / 2)
          : prepared.isRtl
            ? Math.max(MARGIN, PAGE_W - MARGIN - indent - totalWidth)
            : MARGIN + indent;

      for (const run of prepared.runs) {
        let drawText = run.text;
        let drawFont = run.font;
        let runWidth = 0;
        try {
          runWidth = drawFont.widthOfTextAtSize(drawText, size);
        } catch {
          drawText = toWinAnsiSafe(run.text);
          drawFont = fontRegular;
          runWidth = drawFont.widthOfTextAtSize(drawText, size);
        }
        page.drawText(drawText, {
          x: cursorX,
          y,
          size,
          font: drawFont,
          color,
        });
        cursorX += runWidth;
      }
      y -= lineHeight;
    }
  };

  if (parsed.hasMaketitle && parsed.title) {
    drawTextParagraph(parsed.title, {
      size: 16,
      bold: true,
      align: 'center',
      rtl: parsed.isRtlDocument,
      color: rgb(0.06, 0.08, 0.11),
      lineHeight: 22,
    });
    y -= 4;
    if (parsed.author) {
      drawTextParagraph(parsed.author.replace(/\\and\b/g, ' & '), {
        size: 11,
        align: 'center',
        rtl: RTL_CHAR_RE.test(parsed.author),
        color: rgb(0.28, 0.31, 0.36),
        lineHeight: 16,
      });
    }
    if (parsed.date) {
      drawTextParagraph(parsed.date, {
        size: 9.5,
        align: 'center',
        rtl: RTL_CHAR_RE.test(parsed.date),
        color: rgb(0.42, 0.45, 0.5),
        lineHeight: 14,
      });
    }
    y -= 6;
    page.drawLine({
      start: { x: MARGIN, y },
      end: { x: PAGE_W - MARGIN, y },
      thickness: 0.75,
      color: rgb(0.82, 0.84, 0.88),
    });
    y -= 18;
  }

  for (const block of parsed.blocks) {
    if (block.type === 'divider') {
      page = pdfDoc.addPage([PAGE_W, PAGE_H]);
      y = PAGE_H - MARGIN;
      continue;
    }
    if (block.type === 'section' || block.type === 'subsection' || block.type === 'subsubsection') {
      ensureSpace(32);
      const prefix = block.number ? `${block.number}  ` : '';
      const size = block.type === 'section' ? 13.5 : block.type === 'subsection' ? 11.5 : 10.5;
      y -= 6;
      drawTextParagraph(`${prefix}${block.title || ''}`.trim(), {
        size,
        bold: true,
        rtl: Boolean(block.rtl),
        color: rgb(0.07, 0.09, 0.12),
        lineHeight: size + 7,
      });
      y -= 4;
      continue;
    }
    if (block.type === 'display-math' && block.math) {
      ensureSpace(28);
      drawTextParagraph(block.math, {
        size: 10.5,
        align: 'center',
        rtl: false,
        color: rgb(0.08, 0.24, 0.54),
        lineHeight: 16,
      });
      y -= 6;
      continue;
    }
    if (block.type === 'paragraph' && block.segments) {
      const fullText = block.segments
        .map((s) => (s.kind === 'math' ? ` ${s.text} ` : s.text))
        .join('')
        .replace(/\s+/g, ' ')
        .trim();
      if (fullText) {
        drawTextParagraph(fullText, {
          size: 10.5,
          rtl: Boolean(block.rtl),
          lineHeight: 16,
        });
        y -= 6;
      }
      continue;
    }
    if ((block.type === 'itemize' || block.type === 'enumerate') && block.items) {
      block.items.forEach((segs, idx) => {
        const bullet = block.type === 'enumerate' ? `${idx + 1}. ` : '- ';
        const text = segs.map((s) => s.text).join('').replace(/\s+/g, ' ').trim();
        drawTextParagraph(`${bullet}${text}`, {
          size: 10,
          rtl: Boolean(block.rtl),
          indent: 14,
          lineHeight: 15,
        });
      });
      y -= 6;
      continue;
    }
    if (block.type === 'theorem' || block.type === 'frame') {
      ensureSpace(34);
      y -= 4;
      if (block.title) {
        drawTextParagraph(block.title, {
          size: 10.5,
          bold: true,
          rtl: Boolean(block.rtl),
          indent: 10,
          color: rgb(0.08, 0.12, 0.22),
          lineHeight: 15,
        });
      }
      const bodyText = (block.segments || []).map((s) => s.text).join('').replace(/\s+/g, ' ').trim();
      if (bodyText) {
        drawTextParagraph(bodyText, {
          size: 10,
          rtl: Boolean(block.rtl),
          indent: 10,
          lineHeight: 15,
        });
      }
      y -= 8;
      continue;
    }
    if (block.type === 'table' && block.rows && block.rows.length > 0) {
      ensureSpace(block.rows.length * 16 + 24);
      if (block.caption) {
        drawTextParagraph(block.caption, {
          size: 9.5,
          bold: true,
          align: 'center',
          rtl: RTL_CHAR_RE.test(block.caption),
          color: rgb(0.28, 0.31, 0.36),
          lineHeight: 15,
        });
      }
      for (let rIdx = 0; rIdx < block.rows.length; rIdx++) {
        const row = block.rows[rIdx];
        const rowText = row.join('   |   ');
        drawTextParagraph(rowText, {
          size: 9.5,
          bold: rIdx === 0,
          mono: !RTL_CHAR_RE.test(rowText),
          rtl: RTL_CHAR_RE.test(rowText),
          align: 'center',
          color: rgb(0.14, 0.17, 0.21),
          lineHeight: 15,
        });
      }
      y -= 8;
      continue;
    }
    if (block.type === 'figure') {
      const figLabel = block.caption || block.title || 'Figure';
      const targetName = (block.title || '').trim().replace(/^\.\//, '');
      const matchedAsset = targetName
        ? params.files.find((f) => {
            if (!f.binaryBase64) return false;
            const norm = f.name.replace(/\\/g, '/').replace(/^\.\//, '');
            return norm === targetName || getBaseName(norm) === getBaseName(targetName);
          })
        : undefined;
      let embeddedRendered = false;
      if (matchedAsset?.binaryBase64) {
        try {
          const imgBytes = decodeBase64ToBytes(matchedAsset.binaryBase64);
          const lowerName = matchedAsset.name.toLowerCase();
          const embeddedImg = lowerName.endsWith('.png')
            ? await pdfDoc.embedPng(imgBytes)
            : lowerName.endsWith('.jpg') || lowerName.endsWith('.jpeg')
              ? await pdfDoc.embedJpg(imgBytes)
              : null;
          if (embeddedImg) {
            const maxImgW = Math.min(MAX_WIDTH, 380);
            const maxImgH = 260;
            const scale = Math.min(maxImgW / embeddedImg.width, maxImgH / embeddedImg.height, 1);
            const drawW = embeddedImg.width * scale;
            const drawH = embeddedImg.height * scale;
            ensureSpace(drawH + 34);
            const drawX = MARGIN + (MAX_WIDTH - drawW) / 2;
            page.drawImage(embeddedImg, {
              x: drawX,
              y: y - drawH,
              width: drawW,
              height: drawH,
            });
            y -= drawH + 10;
            if (block.caption) {
              drawTextParagraph(block.caption, {
                size: 9.5,
                align: 'center',
                rtl: Boolean(block.rtl),
                color: rgb(0.32, 0.36, 0.42),
                lineHeight: 15,
              });
            }
            embeddedRendered = true;
          }
        } catch {
          embeddedRendered = false;
        }
      }
      if (!embeddedRendered) {
        ensureSpace(44);
        drawTextParagraph(`[Figure: ${figLabel}]`, {
          size: 9.5,
          align: 'center',
          rtl: Boolean(block.rtl),
          color: rgb(0.32, 0.36, 0.42),
          lineHeight: 15,
        });
      }
      y -= 8;
      continue;
    }
    if (block.type === 'code' && block.title) {
      ensureSpace(24);
      for (const codeLine of block.title.split('\n').slice(0, 12)) {
        drawTextParagraph(codeLine, {
          size: 9,
          mono: true,
          rtl: false,
          indent: 10,
          color: rgb(0.2, 0.22, 0.26),
          lineHeight: 13,
        });
      }
      y -= 6;
    }
  }

  const bytes = await pdfDoc.save();
  const safeBytes = new Uint8Array(bytes);
  const blob = new Blob([safeBytes], { type: 'application/pdf' });
  const blobUrl = URL.createObjectURL(blob);

  return {
    bytes: safeBytes,
    blobUrl,
    pageCount: pdfDoc.getPageCount(),
  };
}
