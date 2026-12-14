/**
 * Claude Code 运行时状态行（`Unraveling… (6s · ↓ 274 tokens · thinking)`）的显示。
 * 中文界面下把那个动词换成中文（四字。先求意思对得上原词，再求文雅：能用成语、诗句又不走样的就用）；表里没有的（TodoWrite 里写的“Running tests…”之类）原样显示。
 * 动词表取自 Claude Code 2.1.310；另加执行命令时的 Running。
 */
export const SPINNER_ZH = {
  Accomplishing: '大功将成',
  Actioning: '坐言起行',
  Actualizing: '化虚为实',
  Architecting: '筑台起阁',
  Baking: '炉火慢焙',
  Beaming: '容光焕发',
  "Beboppin'": '踏歌而行',
  Befuddling: '雾里看花',
  Billowing: '云蒸霞蔚',
  Blanching: '沸汤一掠',
  Bloviating: '夸夸其谈',
  Boogieing: '闻歌起舞',
  Boondoggling: '徒劳无功',
  Booping: '轻点鼻尖',
  Bootstrapping: '白手起家',
  Brewing: '松风煮茗',
  Bunning: '蒸笼生烟',
  Burrowing: '入地三尺',
  Calculating: '运筹帷幄',
  Caramelizing: '熬糖成珀',
  Cascading: '飞流直下',
  Catapulting: '一跃千里',
  Cerebrating: '神思飞扬',
  Channeling: '灵感附身',
  Choreographing: '编舞排步',
  Churning: '翻江倒海',
  Clauding: '云中漫步',
  Coalescing: '百川归海',
  Cogitating: '冥思苦想',
  Combobulating: '丝丝入扣',
  Composing: '落笔成章',
  Computing: '掐指推演',
  Concocting: '调配妙方',
  Considering: '再三斟酌',
  Contemplating: '凝神静观',
  Cooking: '若烹小鲜',
  Crafting: '匠心独运',
  Creating: '无中生有',
  Crunching: '精打细算',
  Crystallizing: '凝霜成晶',
  Cultivating: '春耕夏耘',
  Deciphering: '破译天书',
  Deliberating: '深思熟虑',
  Determining: '当机立断',
  "Dilly-dallying": '徘徊踟蹰',
  Discombobulating: '方寸大乱',
  Doing: '躬身力行',
  Doodling: '信笔涂鸦',
  Drizzling: '细雨霏微',
  Ebbing: '潮水渐退',
  Effecting: '见诸实效',
  Elucidating: '拨云见日',
  Embellishing: '锦上添花',
  Enchanting: '施展魔法',
  Envisioning: '胸有成竹',
  Fermenting: '静待酒香',
  "Fiddle-faddling": '拈花弄草',
  Finagling: '巧思妙算',
  Flambéing: '烈火烹油',
  Flibbertigibbeting: '莺啼燕语',
  Flowing: '行云流水',
  Flummoxing: '如堕烟海',
  Fluttering: '蝶舞翩跹',
  Forging: '百炼成钢',
  Forming: '渐成气象',
  Frolicking: '嬉游林泉',
  Frosting: '霜华点缀',
  Gallivanting: '浪迹天涯',
  Galloping: '万马奔腾',
  Garnishing: '点染成画',
  Generating: '生生不息',
  Gesticulating: '手舞足蹈',
  Germinating: '草木萌动',
  Gitifying: '落袋为安',
  Grooving: '渐入佳境',
  Gusting: '长风万里',
  Harmonizing: '琴瑟和鸣',
  Hashing: '反复推敲',
  Hatching: '破壳而出',
  Herding: '放牧群羊',
  Honking: '雁鸣长空',
  Hullaballooing: '锣鼓喧天',
  Hyperspacing: '穿越星河',
  Ideating: '灵光乍现',
  Imagining: '浮想联翩',
  Improvising: '即兴挥毫',
  Incubating: '温养孕育',
  Inferring: '见微知著',
  Infusing: '润物无声',
  Ionizing: '电光石火',
  Jitterbugging: '翩跹回旋',
  Julienning: '细切如丝',
  Kerfuffling: '一阵忙乱',
  Kneading: '揉面待发',
  Leavening: '面起如云',
  Levitating: '御风而行',
  Lollygagging: '浮生半闲',
  Manifesting: '心想事成',
  Marinating: '慢腌入味',
  Meandering: '曲径通幽',
  Metamorphosing: '破茧成蝶',
  Misting: '烟雨朦胧',
  Moonwalking: '月球漫步',
  Moseying: '闲庭信步',
  Mulling: '细细思量',
  Mustering: '秣马厉兵',
  Nebulizing: '化雾成云',
  Nesting: '衔泥筑巢',
  Newspapering: '翻阅邸报',
  Noodling: '随手拨弦',
  Nucleating: '聚沙成塔',
  Onioning: '层层剥开',
  Orbiting: '绕星而行',
  Orchestrating: '指挥若定',
  Osmosing: '潜移默化',
  Perambulating: '踱步沉吟',
  Percolating: '点滴成香',
  Perusing: '披卷细读',
  Philosophizing: '坐而论道',
  Photosynthesizing: '沐光而生',
  Polishing: '打磨如玉',
  Pollinating: '蜂蝶传花',
  Pondering: '沉吟不语',
  Pontificating: '高谈阔论',
  Pouncing: '饿虎扑食',
  Precipitating: '水落石出',
  Prestidigitating: '袖里乾坤',
  Processing: '按部就班',
  Proofing: '温酵待时',
  Propagating: '开枝散叶',
  Puttering: '拾遗补缺',
  Puzzling: '百思求解',
  Quantumizing: '量子跃迁',
  "Razzle-dazzling": '流光溢彩',
  Razzmatazzing: '花团锦簇',
  Recombobulating: '重整旗鼓',
  Reticulating: '织网成纹',
  Roosting: '倦鸟归巢',
  Ruminating: '反复咀嚼',
  Running: '马不停蹄',
  Sautéing: '猛火快炒',
  Scampering: '雀跃前行',
  Schlepping: '负重前行',
  Scurrying: '疾步如飞',
  Seasoning: '调和五味',
  Shenaniganing: '调皮捣蛋',
  Shimmying: '轻摇曼舞',
  Simmering: '文火慢炖',
  Skedaddling: '脚底生风',
  Sketching: '寥寥数笔',
  Slithering: '蜿蜒而行',
  Smooshing: '揉合一体',
  "Sock-hopping": '踢踏起舞',
  Spelunking: '洞中探幽',
  Spinning: '飞旋流转',
  Sprouting: '新芽初绽',
  Stewing: '慢火煨汤',
  Sublimating: '羽化登仙',
  Swirling: '回风流雪',
  Swooping: '鹰击长空',
  Symbioting: '相依共生',
  Synthesizing: '融会贯通',
  Tempering: '淬火成锋',
  Thinking: '凝神思索',
  Thundering: '雷霆万钧',
  Tinkering: '细细敲打',
  Tomfoolering: '插科打诨',
  "Topsy-turvying": '天翻地覆',
  Transfiguring: '脱胎换骨',
  Transmogrifying: '七十二变',
  Transmuting: '点石成金',
  Twisting: '峰回路转',
  Undulating: '波澜起伏',
  Unfurling: '徐徐展卷',
  Unraveling: '抽丝剥茧',
  Vibing: '心随律动',
  Waddling: '蹒跚而行',
  Wandering: '云游四方',
  Warping: '时空折叠',
  Whatchamacalliting: '话到嘴边',
  Whirlpooling: '漩涡回转',
  Whirring: '飞轮嗡鸣',
  Whisking: '搅雪成霜',
  Wibbling: '摇曳生姿',
  Working: '孜孜不倦',
  Wrangling: '驯服烈马',
  Zesting: '橙香四溢',
  Zigzagging: '曲折迂回',
};

const DETAIL_ZH = { thinking: '思考中' };

// Claude Code SDK（stream-json）模式下直接下发的固定状态词，没有 TUI 省略号与括号
const SDK_ACTIVITY = {
  thinking: { zh: '正在思考…', en: 'Thinking…' },
  compacting: { zh: '正在压缩上下文…', en: 'Compacting the conversation…' },
  retrying: { zh: '正在重试…', en: 'Retrying…' },
};

const SPINNER_VERBS = Object.keys(SPINNER_ZH).filter((k) => k !== 'Running');

/** 从 Claude Code 动词表里随机抽一个（供 SDK 模式对话页每轮使用） */
export function pickSpinnerVerb(rand = Math.random) {
  return SPINNER_VERBS[Math.floor(rand() * SPINNER_VERBS.length) % SPINNER_VERBS.length];
}

/**
 * 拆成主文字和补充说明；时间去掉（界面自己计时）。
 * 换成中文时 `orig` 是原来的英文动词（界面上跟在后面小字显示），没换时为空。
 * @returns {{ text: string, detail: string, orig: string }}
 */
export function spinnerText(activity, lang) {
  const s = (activity ?? '').trim();
  const zh = /^zh/i.test(lang ?? '');
  if (Object.hasOwn(SDK_ACTIVITY, s)) {
    return { text: zh ? SDK_ACTIVITY[s].zh : SDK_ACTIVITY[s].en, detail: '', orig: '' };
  }
  const m = s.match(/^(.*?…)\s*(?:\((.*)\))?$/);
  if (!m) return { text: s, detail: '', orig: '' };
  let text = m[1];
  let orig = '';
  const verb = text.slice(0, -1).trim();
  if (zh && Object.hasOwn(SPINNER_ZH, verb)) {
    text = `${SPINNER_ZH[verb]}…`;
    orig = verb;
  }
  const detail = (m[2] ?? '')
    .split('·')
    .map((x) => x.trim())
    .filter((x) => x && !/^\d+[hms](\s*\d+[ms])*$/.test(x))
    .map((x) => (zh ? DETAIL_ZH[x] ?? x.replace(/^thought for (.+)$/, '想了 $1') : x))
    .join(' · ');
  return { text, detail, orig };
}

/**
 * Claude Code 对话页运行中的状态行：
 * - compacting / retrying / 工具调用 / PTY 抓到的完整状态行保持原义；
 * - SDK 模式的 thinking 或空窗等待期：有进行中的 TodoWrite 时优先显示其 activeForm，
 *   否则用本轮抽出的动词（中文四字 + 英文原文），thinking 放进 detail。
 */
export function claudeSpinnerText(activity, tool, lang, verb, activeTodo = '') {
  const s = (activity ?? '').trim();
  if (s === 'thinking' || (!s && !tool)) {
    const zh = /^zh/i.test(lang ?? '');
    const detail = s === 'thinking' ? (zh ? DETAIL_ZH.thinking : 'thinking') : '';
    const todo = (activeTodo ?? '').trim();
    if (todo) {
      return {
        text: /(?:…|\.\.\.)$/.test(todo) ? todo : `${todo}…`,
        detail,
        orig: '',
      };
    }
    return turnVerbText(lang, verb, detail);
  }
  return spinnerText(s, lang);
}

/** 每轮固定一个趣味动词；只在没有更具体的状态时使用。 */
function turnVerbText(lang, verb, detail) {
  const zh = /^zh/i.test(lang ?? '');
  const v = verb && Object.hasOwn(SPINNER_ZH, verb) ? verb : SPINNER_VERBS[0];
  return { text: zh ? `${SPINNER_ZH[v]}…` : `${v}…`, detail, orig: zh ? v : '' };
}

/** Codex / Antigravity 的普通运行空窗和思考可用同一动词；工具与明确状态仍由各引擎的原渲染处理。 */
export function sharedThinkingSpinnerText(agent, activity, tool, lang, verb) {
  if (agent !== 'codex' && agent !== 'agy') return null;
  const s = (activity ?? '').trim();
  if (tool || (s && s !== 'thinking')) return null;
  return turnVerbText(lang, verb, s === 'thinking' ? (/^zh/i.test(lang ?? '') ? DETAIL_ZH.thinking : 'thinking') : '');
}

const CODEX_RETRY_RE = /^Reconnecting\.*\s*(\d+)\s*\/\s*(\d+)(.*)$/i;

const CODEX_RETRY_KIND_KEY = {
  httpConnectionFailed: 'http_connection_failed',
  responseStreamConnectionFailed: 'stream_connection_failed',
  responseStreamDisconnected: 'stream_disconnected',
  responseTooManyFailedAttempts: 'too_many_failed_attempts',
  serverOverloaded: 'server_overloaded',
  rateLimitExceeded: 'rate_limit_exceeded',
  internalServerError: 'internal_server_error',
  unauthorized: 'unauthorized',
  badRequest: 'bad_request',
  usageLimitExceeded: 'usage_limit_exceeded',
  flexUnavailable: 'service_unavailable',
  policyCapacityUnavailable: 'service_unavailable',
};

const CODEX_RETRY_HTTP_KEY = {
  httpConnectionFailed: 'http_connection_failed_http',
  responseStreamConnectionFailed: 'stream_connection_failed_http',
  responseStreamDisconnected: 'stream_disconnected_http',
  responseTooManyFailedAttempts: 'too_many_failed_attempts_http',
};

/** 去掉 Codex `additionalDetails` 末尾的 url / cf-ray / request id 噪声，只留人能一眼看懂的错误摘要。 */
export function shortRetryDetail(raw) {
  let s = (raw ?? '').trim().replace(/\s+/g, ' ');
  if (!s) return '';
  s = s.replace(/,\s*(?:url|cf-ray|request[_ ]id)\s*:.*$/i, '').trim();
  const reqPrefix = s.match(/^error sending request for url \([^)]*\):\s*(.+)$/i);
  if (reqPrefix && reqPrefix[1].trim()) s = reqPrefix[1].trim();
  s = s.replace(/[:;,]\s*$/, '').trim();
  return s;
}

/**
 * 把 Codex 重连时的结构化原因（`codexErrorInfo` + `additionalDetails`）或消息后缀整理成
 * `{ detail, title }`：`detail` 简短展示在状态栏胶囊里，`title` 保留完整详情供悬停查看。
 */
export function codexRetryReason(t, retry, trailing = '') {
  const kind = typeof retry?.kind === 'string' ? retry.kind.trim() : '';
  const code = typeof retry?.http_status === 'number' ? retry.http_status : null;
  const rawDetail = (typeof retry?.detail === 'string' ? retry.detail.trim() : '')
    || trailing.trim().replace(/^[\s\-—:：·(（]+/, '').replace(/[)）]+$/, '').trim();

  let label = '';
  if (code != null && kind && Object.hasOwn(CODEX_RETRY_HTTP_KEY, kind)) {
    label = t(`chat.codex_retry_reason.${CODEX_RETRY_HTTP_KEY[kind]}`, { code });
  } else if (kind && Object.hasOwn(CODEX_RETRY_KIND_KEY, kind)) {
    label = t(`chat.codex_retry_reason.${CODEX_RETRY_KIND_KEY[kind]}`);
  } else if (code != null) {
    label = `HTTP ${code}`;
  }

  const short = shortRetryDetail(rawDetail);
  const parts = [label, short].filter(Boolean);
  const detail = parts.join(' · ');
  const fullParts = [label, rawDetail].filter(Boolean);
  const title = fullParts.join(' — ');
  return { detail, title };
}

/**
 * Codex（app-server）运行中的那一行：`thinking`、`compacting`、重连提示换成中文（重连带上网络/响应失败原因），
 * 正在跑的命令放进后面的小胶囊（主文字说在做什么）。拆法和 Claude 的 `spinnerText` 一样：`{ text, detail, orig, title?, code?, warn? }`
 */
export function codexActivity(t, activity, tool, retry) {
  const s = (activity ?? '').trim();
  if (s === 'compacting') return { text: t('chat.compacting'), detail: '', orig: '' };
  if (s === 'thinking') return { text: t('chat.codex_thinking'), detail: '', orig: '' };
  if (s === 'waiting_agents') return { text: t('chat.codex_waiting_agents'), detail: '', orig: '' };
  const m = s.match(CODEX_RETRY_RE);
  if (m) {
    const { detail, title } = codexRetryReason(t, retry, m[3] ?? '');
    return {
      text: t('chat.codex_retry', { n: m[1], total: m[2] }),
      detail,
      orig: detail ? '' : s,
      title: title || undefined,
      warn: Boolean(detail),
    };
  }
  if (s && tool === 'Bash') return { text: t('chat.codex_running_cmd'), detail: s, orig: '', code: true };
  if (s && tool === 'mcp') return { text: t('chat.running_tool', { tool: s }), detail: '', orig: '' };
  if (!s && tool === 'Edit') return { text: t('chat.codex_editing'), detail: '', orig: '' };
  if (!s && tool === 'WebSearch') return { text: t('chat.codex_searching'), detail: '', orig: '' };
  return { text: s, detail: '', orig: '' };
}
