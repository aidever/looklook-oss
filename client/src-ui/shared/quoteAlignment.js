import { alignMarkdown } from './translationView.js';
import { QUOTE_MAX } from './chat.js';

// Keep the source out of the rendered text and clipboard. Do no matching until selection.
const blocks = new WeakMap();
export function quoteBlock(source, translation) {
  return node => {
    if (node) blocks.set(node, { source, translation });
  };
}

const fallback = { kind: 'selection' };
function match(kind, source) {
  return source && source.length <= QUOTE_MAX ? { kind, source } : fallback;
}

function sentences(text) {
  return text.split(/(?<=[。！？])\s*|(?<=[.!?])\s+|\n+/u).map(s => s.trim()).filter(Boolean);
}

function numbers(text) {
  return (text.match(/\d+(?:\.\d+)?/g) || []).join(',');
}

export function alignQuote(source, translation, selected) {
  if (!selected || selected.length > QUOTE_MAX || !source) return fallback;
  if (!translation || source === translation) return match('exact', selected);
  // A visible phrase must identify one paragraph unambiguously. Never expand
  // a selection to the whole answer if the translator merged paragraphs.
  const pairs = alignMarkdown(source, translation).filter(p => p.translation.includes(selected));
  if (pairs.length !== 1) return fallback;
  const { source: original, translation: shown } = pairs[0];
  if (!original) return match('exact', selected);
  if (/\n\s*\n/.test(original) || /\n\s*\n/.test(shown)) return fallback;
  if (numbers(original) !== numbers(shown)) return fallback;
  const token = selected.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  if (/^[\w./:@~+-]+$/.test(selected) &&
      new RegExp('(?<![\\w/])' + token + '(?![\\w/])').test(original)) {
    return match('exact', selected);
  }
  const src = sentences(original);
  const dst = sentences(shown);
  const index = dst.findIndex(s => s.includes(selected));
  if (src.length === dst.length && index >= 0 &&
      !dst.slice(index + 1).some(s => s.includes(selected)) &&
      src.every((s, i) => {
        // If lengths diverge sharply, the translator may have merged or reordered sentences.
        const ratio = (s.length + 4) / (dst[i].length + 4);
        return ratio >= 0.15 && ratio <= 7 && numbers(s) === numbers(dst[i]);
      })) {
    return match('sentence', src[index]);
  }
  return match('paragraph', original);
}

export function selectionQuote(start, end, selected) {
  const a = start.closest('[data-quote-block]');
  const b = end.closest('[data-quote-block]');
  if (!a && !b) return null;
  const pair = a === b && blocks.get(a);
  return pair ? alignQuote(pair.source, pair.translation, selected) : fallback;
}
