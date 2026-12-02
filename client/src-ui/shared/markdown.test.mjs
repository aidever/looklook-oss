import assert from 'node:assert/strict';
import test from 'node:test';
import { Marked } from 'marked';

import { createMarked } from './markdown.js';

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
