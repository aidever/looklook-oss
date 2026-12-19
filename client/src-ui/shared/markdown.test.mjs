import assert from 'node:assert/strict';
import test from 'node:test';
import { Marked } from 'marked';

import { createMarked, splitSettledMarkdownPrefix } from './markdown.js';

const md = createMarked(Marked);
const parse = (s) => md.parse(s, { async: false }).trim();

test('createMarked: 全角括号与中文标点不被并进自动链接', () => {
  assert.equal(
    parse('（https://github.com/aidever/looklook-oss/actions/runs/46850109522）'),
    '<p>（<a href="https://github.com/aidever/looklook-oss/actions/runs/46850109522">https://github.com/aidever/looklook-oss/actions/runs/46850109522</a>）</p>',
  );
  assert.equal(
    parse('见 https://a.com/x，和 https://b.com/y。'),
    '<p>见 <a href="https://a.com/x">https://a.com/x</a>，和 <a href="https://b.com/y">https://b.com/y</a>。</p>',
  );
  assert.equal(
    parse('【https://a.com/x】、https://b.com/y）后面还有字'),
    '<p>【<a href="https://a.com/x">https://a.com/x</a>】、<a href="https://b.com/y">https://b.com/y</a>）后面还有字</p>',
  );
});

test('createMarked: 保留合法路径里的配对括号与中文路径', () => {
  assert.equal(
    parse('（https://en.wikipedia.org/wiki/Foo_(bar)）'),
    '<p>（<a href="https://en.wikipedia.org/wiki/Foo_(bar)">https://en.wikipedia.org/wiki/Foo_(bar)</a>）</p>',
  );
  assert.equal(
    parse('（https://a.com/x).）'),
    '<p>（<a href="https://a.com/x">https://a.com/x</a>).）</p>',
  );
  assert.equal(
    parse('https://a.com/中文路径）'),
    '<p><a href="https://a.com/%E4%B8%AD%E6%96%87%E8%B7%AF%E5%BE%84">https://a.com/中文路径</a>）</p>',
  );
  assert.equal(parse('[链接](https://a.com/x)'), '<p><a href="https://a.com/x">链接</a></p>');
});

test('splitSettledMarkdownPrefix: 在安全顶层空行拆分并保护围栏代码块与引用定义', () => {
  const short = 'hello\n\nworld';
  assert.deepEqual(splitSettledMarkdownPrefix(short), { settled: '', tail: short });

  const para1 = '这是一段已经写完的长段落，用来测试流式输出时的前缀定型拆分逻辑，确保超过最小字符阈值后能够稳定切分并由 React.memo 长期复用，不再随每个新 token 重复解析。';
  const para2 = '第二段正在流式追加的内容...';
  const doc = `${para1}\n\n${para2}`;
  const split = splitSettledMarkdownPrefix(doc);
  assert.equal(split.settled, `${para1}\n\n`);
  assert.equal(split.tail, para2);
  assert.equal(split.settled + split.tail, doc);

  // 未闭合代码块里的空行不能作为拆分点
  const openFence = `${para1}\n\n\`\`\`js\nconst a = 1;\n\nconst b = 2;`;
  const splitFence = splitSettledMarkdownPrefix(openFence);
  assert.equal(splitFence.settled, `${para1}\n\n`);
  assert.equal(splitFence.tail, '```js\nconst a = 1;\n\nconst b = 2;');

  // 闭合代码块之后的空行可以拆分
  const closedFence = `${para1}\n\n\`\`\`js\nconst a = 1;\n\nconst b = 2;\n\`\`\`\n\n继续写正文`;
  const splitClosed = splitSettledMarkdownPrefix(closedFence);
  assert.equal(splitClosed.settled, `${para1}\n\n\`\`\`js\nconst a = 1;\n\nconst b = 2;\n\`\`\`\n\n`);
  assert.equal(splitClosed.tail, '继续写正文');

  // 包含引用链接定义时回退为整段解析
  const withRef = `${para1}\n\n见 [示例][ref]\n\n[ref]: https://example.com`;
  assert.deepEqual(splitSettledMarkdownPrefix(withRef), { settled: '', tail: withRef });
});
