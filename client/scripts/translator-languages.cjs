// Regenerate from looklook-client with Node 24 and these temporary dependencies:
// npm install --prefix /tmp/lang cldr-core@49.1.0 iso-639-1@3.1.7 i18n-iso-countries@7.14.0
// NODE_PATH=/tmp/lang/node_modules node scripts/translator-languages.cjs
const iso = require('iso-639-1');
const countries = require('i18n-iso-countries');
const territories = require('cldr-core/supplemental/territoryInfo.json').supplemental.territoryInfo;
const fs = require('node:fs');
const names = (locale, type) => new Intl.DisplayNames(locale, { type, fallback: 'none' });
const zh = names('zh', 'language'), en = names('en', 'language');
const cn = names('zh', 'region'), us = names('en', 'region');
const codes = new Set([...iso.getAllCodes(), 'fil', 'yue', 'haw', 'ceb', 'ckb']);
for (const t of Object.values(territories)) {
  for (const key of Object.keys(t.languagePopulation || {})) {
    const code = key.split('_')[0];
    if (zh.of(code) && en.of(code)) codes.add(code);
  }
}
codes.delete('zh');
const languages = [...codes].map(code => ({
  code, native_name: iso.getNativeName(code) || en.of(code),
  zh_name: zh.of(code), en_name: en.of(code) || iso.getName(code),
}));
languages.push(
  {code:'zh-CN',native_name:'简体中文',zh_name:'简体中文',en_name:'Simplified Chinese'},
  {code:'zh-TW',native_name:'繁體中文',zh_name:'繁体中文',en_name:'Traditional Chinese'},
);
const defaults = {TW:'zh-TW',HK:'zh-TW',MO:'zh-TW',CN:'zh-CN',SG:'en',CA:'en',ZA:'en',IE:'en',NO:'nb',PH:'fil',IN:'hi',MY:'ms',LU:'lb',BE:'nl',CH:'de',GB:'en',IL:'he',JP:'ja',ID:'id'};
const regions = {};
for (const [cc, alpha3] of Object.entries(countries.getAlpha2Codes())) {
  const rows = Object.entries(territories[cc]?.languagePopulation || {}).map(([tag, info]) => {
    const base = tag.split('_')[0];
    const code = base === 'zh' ? (tag.includes('Hant') || defaults[cc]==='zh-TW' ? 'zh-TW':'zh-CN') : base;
    return {code, official:!!info._officialStatus, percent:Number(info._populationPercent)};
  }).filter(x=>languages.some(l=>l.code===x.code)).sort((a,b)=>b.official-a.official || b.percent-a.percent);
  const primary = defaults[cc] || rows[0]?.code || 'en';
  regions[cc] = {alpha3, zh:cn.of(cc), en:us.of(cc), primary};
  for(const l of languages) {
    if(l.code===primary || rows.some(x=>x.code===l.code)) (l.regions ||= []).push(cc);
  }
}
Object.assign(languages.find(l=>l.code==="tw"), {zh_name:"契维语",en_name:"Twi",regions:["GH"]});
Object.assign(languages.find(l=>l.code==="tl"), {zh_name:"他加禄语",en_name:"Tagalog",regions:["PH"]});
languages.find(l=>l.code==="kr").regions=["NG","NE","TD","CM"];
languages.find(l=>l.code==="ae").regions=["IR","IN"];
languages.find(l=>l.code==="vo").regions=[]; // constructed, no specific territory
languages.sort((a,b)=>a.en_name.localeCompare(b.en_name,'en'));
console.log(languages.length, languages.filter(l=>!l.zh_name||!l.regions).map(l=>l.code));
fs.writeFileSync('src/translator/languages.json', JSON.stringify({regions,languages}, null, 2)+'\n');
