/**
 * 中文/全角标点不该被并进裸网址（如 `（https://a.com/1）`、`见 https://a.com/1，后文`）：
 * marked 自带的 GFM autolink 只退回 ASCII 标点，遇到全角 `）` 会连同后面的中文一起吃进链接，
 * 点开后浏览器再把 `）` 编码成 `%EF%BC%89`。
 */
export const CJK_URL_STOP_CHARS = '，。、；：！？（）【】「」『』《》〈〉〔〕〖〗［］｛｝＜＞“”‘’〝〞＂＇…';
export const CJK_URL_STOP = new RegExp(`[${CJK_URL_STOP_CHARS}]`);

/** 生成带中文/全角标点截断的 Marked 实例（保持 marked 按需动态导入） */
export function createMarked(Marked) {
  return new Marked({
    gfm: true,
    breaks: false,
    tokenizer: {
      url(src) {
        const cap = this.rules.inline.url.exec(src);
        if (!cap) return;
        let text;
        let href;
        if (cap[2] === '@') {
          text = cap[0];
          href = `mailto:${text}`;
        } else {
          let raw = cap[0];
          const cut = raw.search(CJK_URL_STOP);
          if (cut >= 0) raw = raw.slice(0, cut);
          let prev;
          do {
            prev = raw;
            raw = this.rules.inline._backpedal.exec(raw)?.[0] ?? '';
          } while (prev !== raw);
          if (!raw) return;
          text = raw;
          href = cap[1] === 'www.' ? `http://${raw}` : raw;
        }
        return { type: 'link', raw: text, text, href, tokens: [{ type: 'text', raw: text, text }] };
      },
    },
  });
}
