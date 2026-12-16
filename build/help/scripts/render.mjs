#!/usr/bin/env node
import fs from 'node:fs/promises';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { createHash } from 'node:crypto';

function readArgs(argv) {
  const args = {};
  for (let index = 0; index < argv.length; index++) {
    const key = argv[index];
    if (key === '--force' || key === '--help') args[key.slice(2)] = true;
    else if (key === '--input' || key === '--output') {
      if (!argv[index + 1] || argv[index + 1].startsWith('--')) throw new Error(`Missing value for ${key}`);
      args[key.slice(2)] = argv[++index];
    } else throw new Error(`Unknown argument: ${key}`);
  }
  return args;
}

function text(value, name, required = false) {
  if (value === undefined && !required) return '';
  if (typeof value !== 'string' || (required && !value.trim())) throw new Error(`${name} must be ${required ? 'a non-empty' : 'a'} string`);
  return value.trim();
}

function escapeHTML(value) {
  return value.replace(/[&<>"']/g, character => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[character]);
}

function fragment(value, name) {
  if (value === undefined) return '';
  if (typeof value !== 'string') throw new Error(`${name} must be an HTML string`);
  return value;
}

async function main() {
  const args = readArgs(process.argv.slice(2));
  if (args.help) {
    console.log('Usage: node render.mjs --input <spec.json> --output <document.html> [--force]');
    return;
  }
  if (!args.input || !args.output) throw new Error('Provide --input and --output; use --help for usage');
  const inputPath = path.resolve(args.input);
  const outputPath = path.resolve(args.output);
  if (inputPath === outputPath) throw new Error('Input and output must be different files');
  if (!/\.html?$/i.test(outputPath)) throw new Error('Output must have an .html or .htm extension');
  const spec = JSON.parse((await fs.readFile(inputPath, 'utf8')).replace(/^\uFEFF/, ''));
  if (!spec || typeof spec !== 'object' || Array.isArray(spec)) throw new Error('Input must be a JSON object');
  const title = text(spec.title, 'title', true);
  const project = text(spec.project, 'project') || title;
  const subtitle = text(spec.subtitle, 'subtitle');
  const updated = text(spec.updated, 'updated');
  const version = text(spec.version, 'version');
  const lang = text(spec.lang, 'lang') || 'zh-CN';
  const documentId = text(spec.documentId, 'documentId') || 'doc-' + createHash('sha256').update(title).digest('hex').slice(0, 16);
  if (!Array.isArray(spec.sections) || !spec.sections.length) throw new Error('sections must be a non-empty array');
  const usedIds = new Set();
  const sections = spec.sections.map((section, index) => {
    if (!section || typeof section !== 'object' || Array.isArray(section)) throw new Error(`sections[${index}] must be an object`);
    const sectionTitle = text(section.title, `sections[${index}].title`, true);
    const explicitId = text(section.id, `sections[${index}].id`);
    let id = explicitId || sectionTitle.toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-|-$/g, '') || `section-${index + 1}`;
    if (!/^[A-Za-z0-9][A-Za-z0-9_.:-]*$/.test(id)) throw new Error(`Invalid section ID: ${id}; use ASCII letters, digits, hyphens or underscores`);
    if (explicitId && usedIds.has(id)) throw new Error(`Duplicate section ID: ${id}`);
    const baseId = id;
    let suffix = 2;
    while (usedIds.has(id)) id = `${baseId}-${suffix++}`;
    usedIds.add(id);
    return { id, title: sectionTitle, html: fragment(section.html, `sections[${index}].html`), number: String(index + 1).padStart(2, '0') };
  });
  const metadata = [updated && `更新于 ${updated}`, version && `版本 ${version}`].filter(Boolean);
  const footer = text(spec.footer, 'footer');
  const values = {
    HELP_CSS: await fs.readFile(new URL('../assets/help.css', import.meta.url), 'utf8'),
    HELP_SCRIPT: await fs.readFile(new URL('../assets/help.js', import.meta.url), 'utf8'),
    LANG: escapeHTML(lang), DOCUMENT_ID: escapeHTML(documentId), TITLE: escapeHTML(title), PROJECT: escapeHTML(project),
    SUBTITLE_HTML: subtitle ? `<div class="sub">${escapeHTML(subtitle)}</div>` : '',
    SIDEBAR_LINKS: sections.map(section => `      <a href="#${section.id}"><span>${section.number}</span>${escapeHTML(section.title)}</a>`).join('\n'),
    SIDEBAR_META_HTML: [...metadata.map(escapeHTML), '单文件 HTML · 支持离线阅读'].join('<br>'),
    DOCUMENT_META: escapeHTML(text(spec.eyebrow, 'eyebrow') || [subtitle, ...metadata].filter(Boolean).join(' / ') || title),
    INTRO_HTML: fragment(spec.introHtml, 'introHtml'),
    SECTIONS_HTML: sections.map(section => `    <section class="section" id="${section.id}">\n      <div class="section-head"><span class="section-num">${section.number}</span><h2>${escapeHTML(section.title)}</h2></div>\n${section.html}\n    </section>`).join('\n\n'),
    FOOTER_HTML: [footer && escapeHTML(footer), '单文件 HTML · 支持离线阅读与打印 / 保存 PDF'].filter(Boolean).join('<br>')
  };
  const templatePath = fileURLToPath(new URL('../assets/document.html', import.meta.url));
  const template = await fs.readFile(templatePath, 'utf8');
  const html = template.replace(/\{\{([A-Z_]+)\}\}/g, (match, key) => {
    if (!(key in values)) throw new Error(`Unknown template marker: ${match}`);
    return values[key];
  });
  await fs.mkdir(path.dirname(outputPath), { recursive: true });
  await fs.writeFile(outputPath, html.replace(/\r\n/g, '\n'), { encoding: 'utf8', flag: args.force ? 'w' : 'wx' });
  console.log(JSON.stringify({ output: outputPath, documentId, title, sections: sections.length, defaultTheme: 'apricot', offline: true }, null, 2));
}

main().catch(error => {
  console.error(error.code === 'EEXIST' ? 'Output already exists; use --force only when you intend to replace it.' : error.message);
  process.exitCode = 1;
});
