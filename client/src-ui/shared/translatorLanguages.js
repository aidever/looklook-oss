const fold = (s) => s.normalize('NFD').replace(/\p{M}/gu, '').toLowerCase().replace(/[\s_.'’-]/g, '');

export function languageIndex(languages, regions) {
  const places = Object.entries(regions).map(([cc, r]) => ({
    ...r, cc, codes: [cc, r.alpha3].map(fold),
    names: [r.zh, r.en, ...(cc === 'TW' ? ['臺灣', '台灣'] : [])].map(fold),
  }));
  const byCode = new Map(places.map(r => [r.cc, r]));
  return languages.map(l => ({
    ...l,
    names: [l.zh_name, l.en_name, l.native_name, l.code,
      ...(l.code === 'zh-TW' ? ['zh-Hant', '繁體中文'] : l.code === 'zh-CN' ? ['zh-Hans'] : []),
    ].filter(Boolean).map(fold),
    places: (l.regions || []).map(cc => byCode.get(cc)).filter(Boolean)
      .sort((a, b) => Number(b.primary === l.code) - Number(a.primary === l.code)),
  }));
}

export function searchLanguages(index, query) {
  const terms = query.trim().split(/\s+/).map(fold).filter(Boolean);
  if (!terms.length) return index;
  const matches = [];
  for (const lang of index) {
    let rank = 0;
    const hits = new Set();
    for (const term of terms) {
      let score = lang.names.includes(term) ? 1 : lang.names.some(n => n.includes(term)) ? 3 : Infinity;
      for (const place of lang.places) {
        const exact = place.codes.includes(term) || place.names.includes(term);
        if (exact || place.names.some(n => n.includes(term)) || place.codes.some(n => n.includes(term))) {
          hits.add(place);
          score = Math.min(score, (exact ? 0 : 4) + (lang.code === place.primary ? 0 : 2));
        }
      }
      rank += score;
    }
    if (Number.isFinite(rank)) matches.push({ ...lang, rank, places: [...new Set([...hits, ...lang.places])] });
  }
  return matches.sort((a, b) => a.rank - b.rank);
}
