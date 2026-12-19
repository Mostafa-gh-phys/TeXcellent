import React, { useEffect, useMemo, useRef, useState } from 'react';
import katex from 'katex';
import type { ProjectFile } from '../types/latex';
import type { EditorTheme } from '../utils/themes';
import {
  inlineProjectInputs,
  parseLatexDocument,
  type ParsedBlock,
  type ParsedInlineSegment,
} from '../utils/latexParser';
import { hasRtlChar } from '../utils/bidiLatex';

interface LatexTypesetViewerProps {
  source: string;
  files: ProjectFile[];
  mainFileName?: string;
  zoom: number;
  theme: EditorTheme;
  onInverseSync?: (clickedText: string, clickedWord?: string) => void;
}

function renderKatexHtml(tex: string, displayMode: boolean): string {
  const cleaned = tex
    .replace(/\\(?:label|tag)\{[^}]*\}/g, '')
    .trim();
  if (!cleaned) return '';
  try {
    return katex.renderToString(cleaned, {
      displayMode,
      throwOnError: false,
      strict: 'ignore',
      trust: false,
    });
  } catch {
    return '';
  }
}

function resolveProjectImageUrl(target: string, files: ProjectFile[]): string | null {
  const clean = target.trim().replace(/^\.\//, '');
  if (!clean) return null;
  const targetBase = clean.replace(/\\/g, '/').split('/').pop() || clean;
  const matched = files.find((f) => {
    if (!f.binaryBase64) return false;
    const norm = f.name.replace(/\\/g, '/').replace(/^\.\//, '');
    const base = norm.split('/').pop() || norm;
    return norm === clean || base === targetBase;
  });
  if (!matched?.binaryBase64) return null;
  if (matched.binaryBase64.startsWith('data:')) return matched.binaryBase64;
  const mime = matched.mimeType || (matched.name.toLowerCase().endsWith('.png') ? 'image/png' : 'image/jpeg');
  return `data:${mime};base64,${matched.binaryBase64}`;
}

const InlineSegments: React.FC<{
  segments?: ParsedInlineSegment[];
}> = ({ segments }) => {
  if (!segments || segments.length === 0) return null;
  return (
    <>
      {segments.map((seg, idx) => {
        if (seg.kind === 'math') {
          const html = renderKatexHtml(seg.text, false);
          if (html) {
            return (
              <span
                key={idx}
                dir="ltr"
                className="inline-block align-middle mx-0.5"
                dangerouslySetInnerHTML={{ __html: html }}
              />
            );
          }
          return (
            <code key={idx} dir="ltr" className="text-[0.92em] px-1 rounded bg-neutral-100">
              {seg.text}
            </code>
          );
        }
        if (seg.kind === 'bold') {
          return <strong key={idx} className="font-semibold text-neutral-950">{seg.text}</strong>;
        }
        if (seg.kind === 'italic') {
          return <em key={idx} className="italic">{seg.text}</em>;
        }
        if (seg.kind === 'underline') {
          return <span key={idx} className="underline underline-offset-2">{seg.text}</span>;
        }
        if (seg.kind === 'code') {
          return (
            <code
              key={idx}
              dir="ltr"
              className="font-mono text-[0.88em] px-1 py-0.5 rounded bg-neutral-100 text-neutral-800"
            >
              {seg.text}
            </code>
          );
        }
        if (seg.kind === 'link' && seg.href) {
          return (
            <a
              key={idx}
              href={seg.href}
              target="_blank"
              rel="noreferrer"
              className="text-blue-700 underline underline-offset-2 hover:text-blue-800"
            >
              {seg.text}
            </a>
          );
        }
        if (seg.kind === 'lr') {
          return (
            <bdi key={idx} dir="ltr" className="inline-block">
              {seg.text}
            </bdi>
          );
        }
        if (seg.kind === 'rl') {
          return (
            <bdi key={idx} dir="rtl" className="inline-block">
              {seg.text}
            </bdi>
          );
        }
        if (seg.kind === 'ref') {
          return (
            <span key={idx} className="text-blue-700 font-medium">
              {seg.text}
            </span>
          );
        }
        return <React.Fragment key={idx}>{seg.text}</React.Fragment>;
      })}
    </>
  );
};

export const LatexTypesetViewer: React.FC<LatexTypesetViewerProps> = ({
  source,
  files,
  zoom,
  theme,
  onInverseSync,
}) => {
  const scrollerRef = useRef<HTMLDivElement | null>(null);
  const [paneWidth, setPaneWidth] = useState(0);

  useEffect(() => {
    const el = scrollerRef.current;
    if (!el || typeof ResizeObserver === 'undefined') return;
    const measure = () => {
      const next = Math.round(el.clientWidth || 0);
      if (next > 0) setPaneWidth(next);
    };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(el);
    return () => observer.disconnect();
  }, []);

  const parsed = useMemo(() => {
    const inlined = inlineProjectInputs(source, files);
    return parseLatexDocument(inlined);
  }, [source, files]);

  const handleBlockClick = (text?: string) => {
    if (!onInverseSync || !text) return;
    const clean = text.replace(/\s+/g, ' ').trim();
    if (clean.length >= 2) {
      onInverseSync(clean);
    }
  };

  const renderBlock = (block: ParsedBlock, idx: number) => {
    const dir = block.rtl ? 'rtl' : 'ltr';
    const fontClass = block.rtl ? 'latex-paper-rtl' : 'latex-paper-prose';
    const textAlignClass = block.rtl ? 'text-right' : 'text-left';

    if (block.type === 'divider') {
      return <hr key={idx} className="my-6 border-neutral-200" />;
    }

    if (block.type === 'section') {
      const label = `${block.number ? `${block.number} ` : ''}${block.title || ''}`.trim();
      return (
        <h2
          key={idx}
          dir={dir}
          onClick={() => handleBlockClick(block.title)}
          className={`${fontClass} ${textAlignClass} text-[1.28em] font-bold text-neutral-950 mt-6 mb-2.5 cursor-pointer hover:bg-blue-50/70 rounded px-1 -mx-1 transition-colors`}
        >
          {label}
        </h2>
      );
    }

    if (block.type === 'subsection') {
      const label = `${block.number ? `${block.number} ` : ''}${block.title || ''}`.trim();
      return (
        <h3
          key={idx}
          dir={dir}
          onClick={() => handleBlockClick(block.title)}
          className={`${fontClass} ${textAlignClass} text-[1.08em] font-semibold text-neutral-900 mt-4 mb-2 cursor-pointer hover:bg-blue-50/70 rounded px-1 -mx-1 transition-colors`}
        >
          {label}
        </h3>
      );
    }

    if (block.type === 'subsubsection') {
      const label = `${block.number ? `${block.number} ` : ''}${block.title || ''}`.trim();
      return (
        <h4
          key={idx}
          dir={dir}
          onClick={() => handleBlockClick(block.title)}
          className={`${fontClass} ${textAlignClass} text-[0.98em] font-semibold text-neutral-800 mt-3 mb-1.5 cursor-pointer hover:bg-blue-50/70 rounded px-1 -mx-1 transition-colors`}
        >
          {label}
        </h4>
      );
    }

    if (block.type === 'display-math' && block.math) {
      const html = renderKatexHtml(block.math, true);
      return (
        <div
          key={idx}
          dir="ltr"
          className="my-4 overflow-x-auto text-center text-neutral-950"
          dangerouslySetInnerHTML={html ? { __html: html } : undefined}
        >
          {!html ? block.math : null}
        </div>
      );
    }

    if (block.type === 'paragraph') {
      const plain = (block.segments || []).map((s) => s.text).join(' ');
      return (
        <p
          key={idx}
          dir={dir}
          onClick={() => handleBlockClick(plain)}
          className={`${fontClass} ${textAlignClass} text-[0.96em] leading-[1.82] text-neutral-900 mb-3 cursor-pointer hover:bg-blue-50/50 rounded px-1 -mx-1 transition-colors`}
        >
          <InlineSegments segments={block.segments} />
        </p>
      );
    }

    if (block.type === 'itemize' && block.items) {
      return (
        <ul
          key={idx}
          dir={dir}
          className={`${fontClass} ${textAlignClass} list-disc ${
            block.rtl ? 'pr-6' : 'pl-6'
          } space-y-1.5 my-3 text-[0.95em] leading-[1.75] text-neutral-900`}
        >
          {block.items.map((segs, itemIdx) => (
            <li
              key={itemIdx}
              onClick={() => handleBlockClick(segs.map((s) => s.text).join(' '))}
              className="cursor-pointer hover:bg-blue-50/50 rounded px-1 transition-colors"
            >
              <InlineSegments segments={segs} />
            </li>
          ))}
        </ul>
      );
    }

    if (block.type === 'enumerate' && block.items) {
      return (
        <ol
          key={idx}
          dir={dir}
          className={`${fontClass} ${textAlignClass} list-decimal ${
            block.rtl ? 'pr-6' : 'pl-6'
          } space-y-1.5 my-3 text-[0.95em] leading-[1.75] text-neutral-900`}
        >
          {block.items.map((segs, itemIdx) => (
            <li
              key={itemIdx}
              onClick={() => handleBlockClick(segs.map((s) => s.text).join(' '))}
              className="cursor-pointer hover:bg-blue-50/50 rounded px-1 transition-colors"
            >
              <InlineSegments segments={segs} />
            </li>
          ))}
        </ol>
      );
    }

    if (block.type === 'theorem' || block.type === 'frame') {
      return (
        <div
          key={idx}
          dir={dir}
          className={`${fontClass} ${textAlignClass} my-4 rounded-md border border-neutral-200 bg-neutral-50/80 px-4 py-3`}
        >
          {block.title && (
            <div className="font-semibold text-neutral-950 mb-1 text-[0.96em]">
              {block.title}
            </div>
          )}
          <p className="text-[0.94em] leading-[1.75] text-neutral-800">
            <InlineSegments segments={block.segments} />
          </p>
        </div>
      );
    }

    if (block.type === 'table' && block.rows && block.rows.length > 0) {
      const captionRtl = Boolean(block.caption && hasRtlChar(block.caption));
      const tableRtl = block.rows[0].some((cell) => hasRtlChar(cell));
      return (
        <figure key={idx} className="my-5 overflow-x-auto">
          {block.caption && (
            <figcaption
              dir={captionRtl ? 'rtl' : 'ltr'}
              className={`${
                captionRtl ? 'latex-paper-rtl' : 'latex-paper-prose'
              } text-center text-[0.88em] font-medium text-neutral-700 mb-2`}
            >
              {block.caption}
            </figcaption>
          )}
          <table
            dir={tableRtl ? 'rtl' : 'ltr'}
            className="mx-auto border-collapse text-[0.88em] border-y-2 border-neutral-900 text-neutral-900"
          >
            <thead>
              <tr className="border-b border-neutral-400">
                {block.rows[0].map((cell, ci) => (
                  <th key={ci} className="px-3.5 py-1.5 font-semibold text-center whitespace-nowrap">
                    {cell}
                  </th>
                ))}
              </tr>
            </thead>
            <tbody>
              {block.rows.slice(1).map((row, ri) => (
                <tr key={ri} className="border-b border-neutral-100 last:border-b-0">
                  {row.map((cell, ci) => (
                    <td key={ci} className="px-3.5 py-1.5 text-center whitespace-nowrap">
                      {cell}
                    </td>
                  ))}
                </tr>
              ))}
            </tbody>
          </table>
        </figure>
      );
    }

    if (block.type === 'figure') {
      const imgUrl = block.title ? resolveProjectImageUrl(block.title, files) : null;
      const captionRtl = Boolean(block.caption && hasRtlChar(block.caption));
      return (
        <figure key={idx} className="my-5 text-center">
          {imgUrl ? (
            <img
              src={imgUrl}
              alt={block.caption || block.title || 'Figure'}
              className="mx-auto max-w-full max-h-[360px] object-contain rounded border border-neutral-100"
            />
          ) : (
            <div className="mx-auto max-w-sm px-4 py-6 rounded border border-dashed border-neutral-300 bg-neutral-50 text-xs text-neutral-500">
              [Figure: {block.caption || block.title || 'Untitled'}]
            </div>
          )}
          {block.caption && (
            <figcaption
              dir={captionRtl ? 'rtl' : 'ltr'}
              className={`${
                captionRtl ? 'latex-paper-rtl' : 'latex-paper-prose'
              } text-center text-[0.86em] text-neutral-600 mt-2`}
            >
              {block.caption}
            </figcaption>
          )}
        </figure>
      );
    }

    if (block.type === 'code' && block.title) {
      return (
        <pre
          key={idx}
          dir="ltr"
          className="my-4 p-3 rounded-md bg-neutral-50 border border-neutral-200 font-mono text-[0.82em] leading-relaxed text-neutral-800 overflow-x-auto text-left"
        >
          <code>{block.title}</code>
        </pre>
      );
    }

    return null;
  };

  const fitWidth = paneWidth > 0 ? Math.min(720, Math.max(320, paneWidth - 36)) : 560;
  const zoomFactor = Math.max(0.5, Math.min(2.5, zoom / 100));
  const paperBaseWidth = Math.round(fitWidth * zoomFactor);
  const paperScale = paperBaseWidth / 680;
  const baseFontPx = (14.5 * paperScale).toFixed(2);

  return (
    <div
      ref={scrollerRef}
      data-testid="latex-typeset-viewer"
      className="flex-1 overflow-auto p-3 sm:p-4"
      style={{ backgroundColor: theme.ui.surfaceAlt }}
    >
      <article
        dir={parsed.isRtlDocument ? 'rtl' : 'ltr'}
        className="mx-auto bg-white shadow-sm ring-1 ring-neutral-200 rounded-[2px] text-neutral-900 transition-[width] duration-75"
        style={{
          width: `${paperBaseWidth}px`,
          minHeight: `${Math.round(paperBaseWidth * 1.414)}px`,
          padding: `${Math.round(48 * paperScale)}px ${Math.round(52 * paperScale)}px`,
          fontSize: `${baseFontPx}px`,
        }}
      >
        {parsed.hasMaketitle && parsed.title && (
          <header className="text-center pb-4 mb-5 border-b border-neutral-200">
            <h1
              dir={parsed.isRtlDocument ? 'rtl' : 'ltr'}
              onClick={() => handleBlockClick(parsed.title)}
              className={`${
                parsed.isRtlDocument ? 'latex-paper-rtl text-center' : 'latex-paper-prose'
              } text-[1.52em] font-bold text-neutral-950 leading-snug cursor-pointer hover:bg-blue-50/70 rounded px-1`}
              style={{ textAlign: 'center' }}
            >
              {parsed.title}
            </h1>
            {parsed.author && (
              <div
                dir={hasRtlChar(parsed.author) ? 'rtl' : 'ltr'}
                className={`${
                  hasRtlChar(parsed.author) ? 'latex-paper-rtl' : 'latex-paper-prose'
                } text-[0.98em] text-neutral-600 mt-1.5`}
                style={{ textAlign: 'center' }}
              >
                {parsed.author.replace(/\\and\b/g, ' & ')}
              </div>
            )}
            {parsed.date && (
              <div
                dir={hasRtlChar(parsed.date) ? 'rtl' : 'ltr'}
                className={`${
                  hasRtlChar(parsed.date) ? 'latex-paper-rtl' : 'latex-paper-prose'
                } text-[0.84em] text-neutral-500 mt-0.5`}
                style={{ textAlign: 'center' }}
              >
                {parsed.date}
              </div>
            )}
          </header>
        )}

        {parsed.blocks.length === 0 ? (
          <div className="text-center text-neutral-400 text-sm py-12">
            Start writing LaTeX in the editor to see crisp vector typeset output.
          </div>
        ) : (
          parsed.blocks.map((block, idx) => renderBlock(block, idx))
        )}
      </article>
    </div>
  );
};
