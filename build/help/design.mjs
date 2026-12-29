// Build the optional offline design book from the same Markdown used on GitHub.
import assert from 'node:assert/strict';
import {execFileSync} from 'node:child_process';
import {existsSync, mkdirSync, readFileSync, readdirSync, writeFileSync} from 'node:fs';
import {homedir} from 'node:os';
import {join, resolve} from 'node:path';
import {fileURLToPath} from 'node:url';
import MarkdownIt from 'markdown-it';

const root = fileURLToPath(new URL('../../', import.meta.url));
const docs = join(root, 'docs/design');
const renderer = resolve(process.argv[2] || join(homedir(), '.codex/skills/rtd-html-docs/scripts/render.mjs'));
assert(existsSync(renderer), 'Pass the path to rtd-html-docs/scripts/render.mjs as the first argument');
const read = file => readFileSync(file, 'utf8').replaceAll('\r\n', '\n');
const chapters = readdirSync(docs).filter(f => /^\d\d-[\w-]+\.md$/.test(f)).sort();
const md = new MarkdownIt();
const anchors = new Set();
const references = new Set();

// Retain the source SVG geometry. Namespace local IDs so marker URLs remain
// within their own diagram when all chapters appear in the same document.
const colors = {
  '#fff': 'surface-raised', '#122942': 'ink', '#455e76': 'ink-secondary',
  '#2257c7': 'accent', '#edf4ff': 'accent-soft', '#bbd3fa': 'diagram-accent-line',
  '#526a83': 'diagram-muted', '#dbe4ee': 'diagram-line', '#f3f6fa': 'surface',
  '#f6f9fc': 'surface-subtle', '#f4f6fa': 'surface', '#cedbe7': 'diagram-line',
  '#6646ad': 'diagram-extension', '#f3efff': 'diagram-extension-bg',
  '#d2c4f8': 'diagram-extension-line', '#08796b': 'diagram-response',
  '#e7f8f3': 'surface-subtle', '#9fd9cb': 'diagram-response',
  '#99520e': 'diagram-warning', '#fff5df': 'diagram-warning-bg',
  '#f1d093': 'diagram-warning-line', '#fff0f0': 'diagram-warning-bg', '#b23d47': 'code-ink'
};
function figure(file) {
  const name = file.slice(0, -4);
  const svg = read(join(docs, '../diagrams', file))
    .replaceAll('id="', 'id="' + name + '-')
    .replaceAll('url(#', 'url(#' + name + '-')
    .replace('aria-labelledby="title desc"', 'aria-labelledby="' + name + '-title ' + name + '-desc"')
    .replace(/(fill|stroke)="(#[\da-f]+)"/g, (attr, key, color) =>
      colors[color] ? key + '="var(--' + colors[color] + ',' + color + ')"' : attr);
  return '<figure><div class="diagram">' + svg + '</div></figure>';
}

function chapter(file, index) {
  const id = file.slice(0, -3);
  const [, number, title, body] = read(join(docs, file)).match(/^# (\d+)　(.+)\n([\s\S]+?)\n---\n/);
  assert.equal(+number, index + 1);
  anchors.add(id);
  const html = md.render(body)
    .replace(/<h2>(.+?)<\/h2>/g, (_, heading) => {
      const slug = id + '-' + heading.toLowerCase().replace(/[^\p{L}\p{N} _-]/gu, '').replaceAll(' ', '-');
      assert(!anchors.has(slug), 'Duplicate heading: ' + slug);
      anchors.add(slug);
      return '<h3 id="' + slug + '">' + heading + '</h3>';
    })
    .replace(/href="([^"]+)"/g, (attr, url) => {
      const [target, slug] = decodeURIComponent(url).split('#');
      if (chapters.includes(target)) {
        const anchor = target.slice(0, -3) + (slug ? '-' + slug : '');
        references.add(anchor);
        return 'href="#' + anchor + '"';
      }
      if (!target.startsWith('../')) return attr;
      assert(existsSync(resolve(docs, target)), 'Missing local link: ' + target);
      return 'href="../docs/design/' + url + '"';
    })
    .replaceAll('<table>', '<div class="table-wrap"><table>')
    .replaceAll('</table>', '</table></div>')
    .replace(/<p><img src="\.\.\/diagrams\/([\w-]+\.svg)" alt="[^"]+"[^>]*><\/p>/g,
      (_, image) => figure(image));
  assert(!html.includes('<img '), 'Expected inline illustrations in ' + file);
  return {id, title, html};
}

const sections = chapters.map(chapter);
for (const ref of references) assert(anchors.has(ref), 'Missing chapter link: ' + ref);
const version = JSON.parse(read(join(root, 'client/tauri.conf.json'))).version;
const spec = {
  project: 'mini-remote', title: 'mini-remote 设计说明书',
  subtitle: '软件设计说明书', documentId: 'mini-remote-design-book', version,
  eyebrow: 'Windows x64 / Deepin ARM64 / Android',
  introHtml: '<p class="lead">从发现同事的电脑到第一次点击远端桌面，沿一次双屏协助读懂两端的实现。</p>' +
    '<p class="small">本文对应 v' + version + '，包含双平台远控服务、Android 控制端、后台授权和<a href="#17-relay">自建中继架构与技术路线</a>。正文与插图可离线阅读，源码和专题链接需保留仓库目录。</p>',
  sections
};
function render(name, document) {
  const input = join(root, '.cache/help', name + '.json');
  const output = join(root, 'dist', document.documentId + '.html');
  mkdirSync(join(root, '.cache/help'), {recursive:true});
  writeFileSync(input, JSON.stringify(document));
  execFileSync(process.execPath, [renderer, '--input', input, '--output', output, '--force'], {stdio:'inherit'});
}

// Use the exact same content and figures for the short review copy. Its
// section links are local, while links to other chapters open the full book.
const relay = sections.find(s => s.id === '17-relay');
assert(relay, 'Missing relay design chapter');
const [intro, ...topics] = relay.html
  .replaceAll('href="#', 'href="mini-remote-design-book.html#')
  .split(/<h3 id="[^"]+">([^<]+)<\/h3>/);
assert(topics.length && topics.length % 2 === 0, 'Expected relay section headings');
const relaySections = [];
for (let i = 0; i < topics.length; i += 2) {
  relaySections.push({id: 'relay-' + (i / 2 + 1), title: topics[i], html: topics[i + 1]});
}
render('design', spec);
render('relay-design', {
  project: spec.project, title: relay.title, subtitle: '远程控制设计专题',
  documentId: 'mini-remote-relay-design', version,
  eyebrow: 'mini-remote / Windows · Deepin · Android',
  introHtml: intro.replace('<p>', '<p class="lead">'),
  sections: relaySections
});
