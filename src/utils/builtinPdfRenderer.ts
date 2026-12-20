import { PDFDocument, PDFFont, StandardFonts, rgb } from 'pdf-lib';
import fontkit from '@pdf-lib/fontkit';
import type { CompilerMode, ProjectFile } from '../types/latex.ts';
import { inlineProjectInputs, parseLatexDocument } from './latexParser.ts';
import { latexMathToUnicode, splitBidiRunsForFontkit } from './pdfTextShaper.ts';

const RTL_CHAR_RE = /[\u0600-\u06FF\u0750-\u077F\u08A0-\u08FF\uFB50-\uFDFF\uFE70-\uFEFF]/;

const cachedFontBytes = new Map<string, Uint8Array | null>();

function toWinAnsiSafe(text: string): string {
  return text
    .replace(/[\u0600-\u06FF\u0750-\u077F\u08A0-\u08FF\uFB50-\uFDFF\uFE70-\uFEFF]/g, '?')
    .replace(/[^\x20-\x7E\xA0-\xFF]/g, ' ');
}

function decodeBase64ToBytes(b64: string): Uint8Array {
  const clean = b64.includes(',') ? b64.split(',').pop() || '' : b64;
  if (typeof Buffer !== 'undefined' && typeof Buffer.from === 'function') {
    return new Uint8Array(Buffer.from(clean, 'base64'));
  }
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

export function detectTableIsRtl(rows: string[][]): boolean {
  if (rows.length === 0) return false;
  const headerSample = rows[0].join(' ');
  const rtlMatches = headerSample.match(/[\u0600-\u06FF\u0750-\u077F\u08A0-\u08FF]/g) || [];
  const latinMatches = headerSample.match(/[A-Za-z]/g) || [];
  return rtlMatches.length > latinMatches.length;
}

export interface BuiltInPdfFonts {
  latinRegular: Uint8Array | null;
  latinBold: Uint8Array | null;
  mono: Uint8Array | null;
  arabicRegular: Uint8Array | null;
  arabicBold: Uint8Array | null;
}

export interface BuiltInPdfResult {
  bytes: Uint8Array;
  blobUrl: string;
  pageCount: number;
}

/**
 * Shared publication-grade built-in vector PDF typesetter used by BOTH the
 * Node/Electron backend (`server.ts`) and the Rust/Tauri frontend fallback.
 * Draws real Unicode fonts (Latin, Math, Persian/Arabic RTL), booktabs tables,
 * framed equations, shaded theorem & code blocks, embedded PNG/JPG figures,
 * and crisp page footers.
 */
export async function buildBuiltInPdfBytes(params: {
  source: string;
  projectName: string;
  creatorLabel: string;
  files: ProjectFile[];
  fonts: BuiltInPdfFonts;
}): Promise<{ bytes: Uint8Array; pageCount: number }> {
  const inlinedSource = inlineProjectInputs(params.source, params.files);
  const parsed = parseLatexDocument(inlinedSource);
  const pdfDoc = await PDFDocument.create();
  pdfDoc.registerFontkit(fontkit);

  pdfDoc.setTitle((parsed.title || params.projectName || 'TeXcellent Document').slice(0, 120));
  pdfDoc.setAuthor((parsed.author || 'TeXcellent').slice(0, 120));
  pdfDoc.setCreator(params.creatorLabel);

  const hasUnicodeFont = Boolean(params.fonts.latinRegular);
  const fontRegular: PDFFont = params.fonts.latinRegular
    ? await pdfDoc.embedFont(params.fonts.latinRegular)
    : await pdfDoc.embedFont(StandardFonts.TimesRoman);
  const fontBold: PDFFont = params.fonts.latinBold
    ? await pdfDoc.embedFont(params.fonts.latinBold)
    : hasUnicodeFont
      ? fontRegular
      : await pdfDoc.embedFont(StandardFonts.TimesRomanBold);
  const fontMono: PDFFont = params.fonts.mono
    ? await pdfDoc.embedFont(params.fonts.mono)
    : hasUnicodeFont
      ? fontRegular
      : await pdfDoc.embedFont(StandardFonts.Courier);
  const fontRtlRegular: PDFFont = params.fonts.arabicRegular
    ? await pdfDoc.embedFont(params.fonts.arabicRegular)
    : fontRegular;
  const fontRtlBold: PDFFont = params.fonts.arabicBold
    ? await pdfDoc.embedFont(params.fonts.arabicBold)
    : fontRtlRegular;

  const PAGE_W = 595.28; // A4 width (pt)
  const PAGE_H = 841.89; // A4 height (pt)
  const MARGIN = 52;
  const FOOTER_RESERVED = 46;
  const MAX_WIDTH = PAGE_W - MARGIN * 2;

  const INK_PRIMARY = rgb(0.06, 0.07, 0.09);
  const INK_BODY = rgb(0.09, 0.11, 0.13);
  const INK_MUTED = rgb(0.32, 0.36, 0.42);
  const INK_MATH = rgb(0.07, 0.19, 0.46);
  const RULE_STRONG = rgb(0.18, 0.21, 0.26);
  const RULE_MID = rgb(0.55, 0.59, 0.65);
  const RULE_LIGHT = rgb(0.82, 0.85, 0.89);
  const BG_SUBTLE = rgb(0.968, 0.973, 0.982);
  const BG_MATH = rgb(0.965, 0.976, 0.996);
  const ACCENT_BAR = rgb(0.16, 0.38, 0.72);

  let page = pdfDoc.addPage([PAGE_W, PAGE_H]);
  let y = PAGE_H - MARGIN;

  const ensureSpace = (needed: number) => {
    if (y - needed < FOOTER_RESERVED) {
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

  const drawSingleLineAt = (
    line: string,
    x: number,
    baselineY: number,
    opts: {
      size: number;
      bold?: boolean;
      mono?: boolean;
      rtl?: boolean;
      color?: ReturnType<typeof rgb>;
    }
  ) => {
    const prepared = prepareRuns(line, Boolean(opts.bold), Boolean(opts.rtl), Boolean(opts.mono));
    const color = opts.color ?? INK_BODY;
    let cursorX = x;
    for (const run of prepared.runs) {
      let drawText = run.text;
      let drawFont = run.font;
      let runWidth = 0;
      try {
        runWidth = drawFont.widthOfTextAtSize(drawText, opts.size);
      } catch {
        drawText = toWinAnsiSafe(run.text);
        drawFont = fontRegular;
        runWidth = drawFont.widthOfTextAtSize(drawText, opts.size);
      }
      page.drawText(drawText, {
        x: cursorX,
        y: baselineY,
        size: opts.size,
        font: drawFont,
        color,
      });
      cursorX += runWidth;
    }
  };

  const measureText = (
    raw: string,
    size: number,
    bold = false,
    rtlHint = false,
    mono = false
  ): number => {
    try {
      const prepared = prepareRuns(raw, bold, rtlHint, mono);
      return measurePreparedRuns(prepared.runs, size);
    } catch {
      return raw.length * size * 0.52;
    }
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
      maxWidth?: number;
    } = {}
  ) => {
    const size = opts.size ?? 10.5;
    const bold = opts.bold ?? false;
    const mono = opts.mono ?? false;
    const indent = opts.indent ?? 0;
    const color = opts.color ?? INK_BODY;
    const lineHeight = opts.lineHeight ?? Math.round(size * 1.52);
    const rtlHint = opts.rtl ?? RTL_CHAR_RE.test(raw);
    const clean = latexMathToUnicode(raw);
    const availW = Math.max(100, (opts.maxWidth ?? MAX_WIDTH) - indent);

    const lines = wrapTextByWidth(clean, availW, (sample) =>
      measureText(sample, size, bold, rtlHint, mono)
    );
    for (const line of lines) {
      ensureSpace(lineHeight + 2);
      const prepared = prepareRuns(line, bold, rtlHint, mono);
      const totalWidth = measurePreparedRuns(prepared.runs, size);

      const startX =
        opts.align === 'center'
          ? Math.max(MARGIN, (PAGE_W - totalWidth) / 2)
          : prepared.isRtl
            ? Math.max(MARGIN, PAGE_W - MARGIN - indent - totalWidth)
            : MARGIN + indent;

      drawSingleLineAt(line, startX, y, { size, bold, mono, rtl: rtlHint, color });
      y -= lineHeight;
    }
  };

  // Document Title Block
  if (parsed.hasMaketitle && parsed.title) {
    drawTextParagraph(parsed.title, {
      size: 16.5,
      bold: true,
      align: 'center',
      rtl: parsed.isRtlDocument,
      color: INK_PRIMARY,
      lineHeight: 24,
    });
    y -= 4;
    if (parsed.author) {
      drawTextParagraph(parsed.author.replace(/\\and\b/g, ' & '), {
        size: 11,
        align: 'center',
        rtl: RTL_CHAR_RE.test(parsed.author),
        color: INK_MUTED,
        lineHeight: 16,
      });
    }
    if (parsed.date) {
      drawTextParagraph(parsed.date, {
        size: 9.5,
        align: 'center',
        rtl: RTL_CHAR_RE.test(parsed.date),
        color: INK_MUTED,
        lineHeight: 14,
      });
    }
    y -= 6;
    page.drawLine({
      start: { x: MARGIN, y },
      end: { x: PAGE_W - MARGIN, y },
      thickness: 0.9,
      color: RULE_MID,
    });
    y -= 20;
  }

  for (const block of parsed.blocks) {
    if (block.type === 'divider') {
      page = pdfDoc.addPage([PAGE_W, PAGE_H]);
      y = PAGE_H - MARGIN;
      continue;
    }

    if (block.type === 'section' || block.type === 'subsection' || block.type === 'subsubsection') {
      ensureSpace(38);
      const prefix = block.number ? `${block.number}  ` : '';
      const size = block.type === 'section' ? 13.5 : block.type === 'subsection' ? 11.5 : 10.5;
      y -= block.type === 'section' ? 9 : 6;
      drawTextParagraph(`${prefix}${block.title || ''}`.trim(), {
        size,
        bold: true,
        rtl: Boolean(block.rtl),
        color: INK_PRIMARY,
        lineHeight: size + 8,
      });
      if (block.type === 'section') {
        page.drawLine({
          start: { x: MARGIN, y: y + 4 },
          end: { x: PAGE_W - MARGIN, y: y + 4 },
          thickness: 0.5,
          color: RULE_LIGHT,
        });
        y -= 3;
      } else {
        y -= 2;
      }
      continue;
    }

    if (block.type === 'display-math' && block.math) {
      const cleanMath = latexMathToUnicode(block.math);
      const mathSize = 11;
      const lines = wrapTextByWidth(cleanMath, MAX_WIDTH - 48, (s) =>
        measureText(s, mathSize, false, false, false)
      );
      const lineH = 18;
      const boxH = lines.length * lineH + 14;
      ensureSpace(boxH + 8);
      const boxY = y - boxH + 8;
      page.drawRectangle({
        x: MARGIN + 10,
        y: boxY,
        width: MAX_WIDTH - 20,
        height: boxH,
        color: BG_MATH,
        borderColor: RULE_LIGHT,
        borderWidth: 0.6,
      });
      let lineY = y - 10;
      for (const mLine of lines) {
        const w = measureText(mLine, mathSize, false, false, false);
        drawSingleLineAt(mLine, MARGIN + (MAX_WIDTH - w) / 2, lineY, {
          size: mathSize,
          color: INK_MATH,
        });
        lineY -= lineH;
      }
      y = boxY - 12;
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
          lineHeight: 16.5,
        });
        y -= 6;
      }
      continue;
    }

    if ((block.type === 'itemize' || block.type === 'enumerate') && block.items) {
      block.items.forEach((segs, idx) => {
        const marker = block.type === 'enumerate' ? `${idx + 1}. ` : '• ';
        const text = segs.map((s) => s.text).join('').replace(/\s+/g, ' ').trim();
        drawTextParagraph(`${marker}${text}`, {
          size: 10.5,
          rtl: Boolean(block.rtl),
          indent: 16,
          lineHeight: 16,
        });
      });
      y -= 6;
      continue;
    }

    if (block.type === 'theorem' || block.type === 'frame') {
      const isRtl = Boolean(block.rtl);
      const bodyText = (block.segments || []).map((s) => s.text).join('').replace(/\s+/g, ' ').trim();
      const padX = 14;
      const innerW = MAX_WIDTH - padX * 2;
      const titleLines = block.title
        ? wrapTextByWidth(latexMathToUnicode(block.title), innerW, (s) =>
            measureText(s, 10.5, true, isRtl, false)
          )
        : [];
      const bodyLines = bodyText
        ? wrapTextByWidth(latexMathToUnicode(bodyText), innerW, (s) =>
            measureText(s, 10, false, isRtl, false)
          )
        : [];
      const totalH = titleLines.length * 16 + bodyLines.length * 15 + 16;
      ensureSpace(totalH + 10);

      const boxY = y - totalH + 6;
      page.drawRectangle({
        x: MARGIN,
        y: boxY,
        width: MAX_WIDTH,
        height: totalH,
        color: BG_SUBTLE,
        borderColor: RULE_LIGHT,
        borderWidth: 0.6,
      });
      page.drawRectangle({
        x: isRtl ? PAGE_W - MARGIN - 3 : MARGIN,
        y: boxY,
        width: 3,
        height: totalH,
        color: ACCENT_BAR,
      });

      let cursorY = y - 10;
      for (const tl of titleLines) {
        const w = measureText(tl, 10.5, true, isRtl, false);
        const tx = isRtl ? PAGE_W - MARGIN - padX - w : MARGIN + padX;
        drawSingleLineAt(tl, tx, cursorY, {
          size: 10.5,
          bold: true,
          rtl: isRtl,
          color: INK_PRIMARY,
        });
        cursorY -= 16;
      }
      for (const bl of bodyLines) {
        const w = measureText(bl, 10, false, isRtl, false);
        const bx = isRtl ? PAGE_W - MARGIN - padX - w : MARGIN + padX;
        drawSingleLineAt(bl, bx, cursorY, {
          size: 10,
          rtl: isRtl,
          color: INK_BODY,
        });
        cursorY -= 15;
      }
      y = boxY - 12;
      continue;
    }

    if (block.type === 'table' && block.rows && block.rows.length > 0) {
      const colCount = Math.max(...block.rows.map((r) => r.length), 1);
      const tableIsRtl = detectTableIsRtl(block.rows);
      const cellFontSize = 9.5;
      const cellPadX = 8;
      const cellLineH = 14;
      const tableW = MAX_WIDTH - 12;
      const tableLeft = MARGIN + 6;

      // Compute natural proportional column widths
      const rawMaxWidths = new Array<number>(colCount).fill(48);
      for (let rIdx = 0; rIdx < block.rows.length; rIdx++) {
        const row = block.rows[rIdx];
        for (let c = 0; c < colCount; c++) {
          const val = latexMathToUnicode(row[c] || '');
          const w = measureText(val, cellFontSize, rIdx === 0, RTL_CHAR_RE.test(val), false) + cellPadX * 2;
          rawMaxWidths[c] = Math.max(rawMaxWidths[c], Math.min(220, w));
        }
      }
      const sumRaw = rawMaxWidths.reduce((a, b) => a + b, 0) || 1;
      const colWidths = rawMaxWidths.map((w) => (w / sumRaw) * tableW);

      const wrappedRows = block.rows.map((row, rIdx) => {
        const cells = [];
        for (let c = 0; c < colCount; c++) {
          const cellRaw = latexMathToUnicode(row[c] || '');
          const isCellRtl = RTL_CHAR_RE.test(cellRaw);
          const lines = wrapTextByWidth(
            cellRaw,
            Math.max(24, colWidths[c] - cellPadX * 2),
            (s) => measureText(s, cellFontSize, rIdx === 0, isCellRtl, false)
          );
          cells.push({ lines, isRtl: isCellRtl });
        }
        const rowH = Math.max(...cells.map((cell) => cell.lines.length), 1) * cellLineH + 10;
        return { cells, rowH };
      });

      const totalTableH = wrappedRows.reduce((acc, r) => acc + r.rowH, 0) + (block.caption ? 22 : 6);
      ensureSpace(totalTableH + 12);

      if (block.caption) {
        drawTextParagraph(block.caption, {
          size: 9.5,
          bold: true,
          align: 'center',
          rtl: RTL_CHAR_RE.test(block.caption),
          color: INK_MUTED,
          lineHeight: 15,
        });
        y -= 4;
      }

      // Academic booktabs top rule
      let tableY = y + 4;
      page.drawLine({
        start: { x: tableLeft, y: tableY },
        end: { x: tableLeft + tableW, y: tableY },
        thickness: 1.15,
        color: RULE_STRONG,
      });

      for (let rIdx = 0; rIdx < wrappedRows.length; rIdx++) {
        const { cells, rowH } = wrappedRows[rIdx];
        const rowBottomY = tableY - rowH;

        if (rIdx === 0) {
          page.drawRectangle({
            x: tableLeft,
            y: rowBottomY,
            width: tableW,
            height: rowH,
            color: BG_SUBTLE,
          });
        }

        for (let c = 0; c < colCount; c++) {
          const visualCol = tableIsRtl ? colCount - 1 - c : c;
          let colX = tableLeft;
          for (let k = 0; k < visualCol; k++) colX += colWidths[k];
          const colW = colWidths[visualCol];
          const cell = cells[c];
          let textY = tableY - 12.5;
          for (const lineText of cell.lines) {
            const tw = measureText(lineText, cellFontSize, rIdx === 0, cell.isRtl, false);
            const tx =
              rIdx === 0
                ? colX + (colW - tw) / 2
                : cell.isRtl
                  ? colX + colW - cellPadX - tw
                  : visualCol === 0
                    ? colX + cellPadX
                    : colX + (colW - tw) / 2;
            drawSingleLineAt(lineText, tx, textY, {
              size: cellFontSize,
              bold: rIdx === 0,
              rtl: cell.isRtl,
              color: rIdx === 0 ? INK_PRIMARY : INK_BODY,
            });
            textY -= cellLineH;
          }
        }

        tableY = rowBottomY;
        if (rIdx === 0) {
          // Booktabs midrule beneath header
          page.drawLine({
            start: { x: tableLeft, y: tableY },
            end: { x: tableLeft + tableW, y: tableY },
            thickness: 0.75,
            color: RULE_MID,
          });
        } else if (rIdx === wrappedRows.length - 1) {
          // Booktabs bottom rule
          page.drawLine({
            start: { x: tableLeft, y: tableY },
            end: { x: tableLeft + tableW, y: tableY },
            thickness: 1.15,
            color: RULE_STRONG,
          });
        } else {
          page.drawLine({
            start: { x: tableLeft, y: tableY },
            end: { x: tableLeft + tableW, y: tableY },
            thickness: 0.35,
            color: RULE_LIGHT,
          });
        }
      }

      y = tableY - 16;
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
            const maxImgW = Math.min(MAX_WIDTH, 390);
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
                color: INK_MUTED,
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
          color: INK_MUTED,
          lineHeight: 15,
        });
      }
      y -= 8;
      continue;
    }

    if (block.type === 'code' && block.title) {
      const codeLines = block.title.split('\n').slice(0, 18);
      const lineH = 13.5;
      const boxH = codeLines.length * lineH + 14;
      ensureSpace(boxH + 8);
      const boxY = y - boxH + 6;
      page.drawRectangle({
        x: MARGIN,
        y: boxY,
        width: MAX_WIDTH,
        height: boxH,
        color: BG_SUBTLE,
        borderColor: RULE_LIGHT,
        borderWidth: 0.6,
      });
      let codeY = y - 10;
      for (const codeLine of codeLines) {
        drawSingleLineAt(codeLine, MARGIN + 10, codeY, {
          size: 8.8,
          mono: true,
          color: INK_BODY,
        });
        codeY -= lineH;
      }
      y = boxY - 12;
    }
  }

  // Draw crisp page number footer on every page
  const allPages = pdfDoc.getPages();
  const totalPages = allPages.length;
  for (let i = 0; i < totalPages; i++) {
    const p = allPages[i];
    const label = `${i + 1} / ${totalPages}`;
    const labelW = fontRegular.widthOfTextAtSize(label, 8.5);
    p.drawText(label, {
      x: (PAGE_W - labelW) / 2,
      y: 26,
      size: 8.5,
      font: fontRegular,
      color: INK_MUTED,
    });
  }

  const bytes = await pdfDoc.save();
  return {
    bytes: new Uint8Array(bytes),
    pageCount: totalPages,
  };
}

/**
 * Full browser/webview built-in LaTeX PDF typesetter used by the Rust/Tauri edition
 * when no local TeX Live or MiKTeX installation is present.
 */
export async function renderBuiltInPdfClientSide(params: {
  source: string;
  projectName: string;
  mode: CompilerMode;
  files: ProjectFile[];
  mainFileName?: string;
}): Promise<BuiltInPdfResult> {
  const [latinRegular, latinBold, mono, arabicRegular, arabicBold] = await Promise.all([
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

  const { bytes, pageCount } = await buildBuiltInPdfBytes({
    source: params.source,
    projectName: params.projectName,
    creatorLabel: `TeXcellent (Built-in Typesetter / ${params.mode})`,
    files: params.files,
    fonts: {
      latinRegular,
      latinBold,
      mono,
      arabicRegular,
      arabicBold,
    },
  });

  const safeBytes = new Uint8Array(bytes);
  const blob = new Blob([safeBytes], { type: 'application/pdf' });
  const blobUrl = URL.createObjectURL(blob);

  return {
    bytes: safeBytes,
    blobUrl,
    pageCount,
  };
}
