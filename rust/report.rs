use crate::envelope::{
    AppError, ArtifactRecord, CommandErrorBody, CommandErrorCategory, CommandResult,
    assert_separate_command_files, attach_reply_template, command_failure, format_ecma_f64,
    read_command_input_from, render_result, resolve_path,
};
use crate::{CliResult, NextAction};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use url::Url;

const NODE_WIDTH: f64 = 350.0;
const COLUMN_GAP: f64 = 170.0;
const ROW_GAP: f64 = 54.0;
const MARGIN: f64 = 32.0;
const FIRST_PORT_Y: f64 = 63.0;
const PORT_STEP: f64 = 20.0;

const REPORT_CSS: &str = r#"
:root {
  color-scheme: light;
  --ink: #27232a;
  --muted: #625b68;
  --line: #e3dfe5;
  --accent: #5c246a;
  --accent-wash: #f5eff7;
  --paper: #fff;
  --wash: #f8f6f9;
  --page-gutter: 38px;
  --display: "Source Han Serif SC", "Noto Serif CJK SC", "Songti SC", "Iowan Old Style", Georgia, serif;
  font-family: "Avenir Next", "Helvetica Neue", "PingFang SC", "Microsoft YaHei", sans-serif;
  color: var(--ink);
  background: var(--paper);
  line-height: 1.7;
  font-size: 15px;
}
* { box-sizing: border-box; }
body { margin: 0; }
a { color: var(--accent); text-underline-offset: 3px; overflow-wrap: anywhere; }
a:focus-visible, button:focus-visible, input:focus-visible, select:focus-visible {
  outline: 2px solid var(--accent); outline-offset: 4px;
}
button, input, select { font: inherit; color: inherit; }
button, select, input { border: 1px solid var(--line); border-radius: 6px; background: white; padding: 7px 12px; }
button { cursor: pointer; transition: background .15s, border-color .15s; }
button:hover { background: var(--accent-wash); border-color: var(--accent); }
input[type=range] { padding: 0; width: 100px; accent-color: var(--accent); }
input[type=search] { background: var(--wash); padding: 5px 10px; }
.primary-button { color: var(--accent); border-color: var(--accent); font-weight: 600; }
h1, h2, h3, p { margin: 0; }
p { white-space: pre-wrap; overflow-wrap: anywhere; }
h1 { text-wrap: balance; overflow-wrap: anywhere; font-family: var(--display); font-size: clamp(32px,4.25vw,60px); font-weight: 600; line-height: 1.3; letter-spacing: -.025em; max-width: 920px; }
h2 { font-family: var(--display); font-size: clamp(24px,2.65vw,33px); line-height: 1.4; font-weight: 600; margin: 0 0 22px; }
h3 { font-size: 16px; line-height: 1.5; font-weight: 600; }
.localized { display: block; }
[data-language=en] [data-language-text=zh]:not([data-only]),
[data-language=zh] [data-language-text=en]:not([data-only]) { display: none; }
[data-only]::after { content: attr(data-only); font-size: 10px; font-weight: 400; color: var(--muted); margin-left: 5px; }
.toolbar { position: sticky; top: 0; z-index: 3; background: #fff; border-bottom: 1px solid var(--line); padding: 14px max(28px,calc((100vw - 1280px)/2)); display: flex; align-items: center; gap: 14px; font-size: 12px; }
.brand { font-weight: 600; letter-spacing: .09em; margin-right: auto; display: flex; align-items: center; gap: 12px; }
.brand .localized { font-weight: 400; letter-spacing: .02em; color: var(--muted); }
.brand-divider { color: #ccc7d0; font-weight: 400; }
.page { max-width: 1280px; margin: auto; padding: 0 var(--page-gutter) 64px; }
.hero {
  position: relative;
  isolation: isolate;
  overflow: hidden;
  background: linear-gradient(106deg, #fcfafc 8%, #f4edf9 53%, #eadef7 100%);
  border-bottom: 1px solid var(--line);
}
.hero::before {
  content: "";
  position: absolute;
  inset: 0 0 0 max(24%, calc(50% - 220px));
  z-index: -1;
  background: var(--cover-art) 62% 48% / cover no-repeat;
  mask-image: linear-gradient(90deg, transparent, #000 55%);
}
.cover-copy {
  display: grid;
  align-content: center;
  max-width: 1280px;
  min-height: clamp(290px, 31vw, 380px);
  margin: auto;
  padding: clamp(46px, 6vw, 78px) var(--page-gutter);
}
.cover-copy > :is(h1, .subtitle) { width: min(62%, 740px); }
.eyebrow { color: var(--accent); font-size: 12px; font-weight: 600; letter-spacing: .115em; margin-bottom: 15px; }
.eyebrow::after { content: ""; display: block; width: 36px; height: 2px; background: var(--accent); margin-top: 8px; }
.subtitle { margin-top: 22px; max-width: 780px; font-size: 15px; color: var(--muted); line-height: 1.85; }
.layout { display: grid; grid-template-columns: 154px minmax(0,1fr); gap: 35px; margin-top: 39px; }
.toc { position: sticky; top: 100px; align-self: start; font-size: 12px; max-height: 80vh; overflow: auto; }
.toc-title { color: var(--muted); font-size: 10px; letter-spacing: .14em; margin-bottom: 16px; padding-left: 12px; }
.toc a { display: block; text-decoration: none; color: var(--muted); border-left: 2px solid var(--line); padding: 7px 12px; }
.toc a .localized { display: inline; }
.toc a:hover { border-color: var(--accent); color: var(--accent); background: var(--accent-wash); }
main { min-width: 0; }
.section { border-bottom: 1px solid var(--line); padding: 0 0 32px; margin-bottom: 32px; scroll-margin-top: 90px; }
.prose { margin-bottom: 18px; max-width: 84ch; font-size: 15px; line-height: 1.9; }
.source-refs { color: var(--muted); font-size: 12px; margin-top: 12px; }
:where(.source-refs) > .localized { display: inline; }
.source-refs a { color: var(--accent); text-decoration: none; margin-inline-start: 4px; }
.source-refs a:hover { text-decoration: underline; }
.table-wrap { overflow: auto; margin-top: 20px; }
.table-controls { display: flex; justify-content: space-between; gap: 12px; align-items: center; margin-bottom: 14px; font-size: 11px; color: var(--muted); }
.table-controls label { display: flex; align-items: center; gap: 10px; }
.table-controls label > .localized { flex-shrink: 0; white-space: nowrap; }
.table-controls input { max-width: 200px; width: 100%; }
table { width: 100%; border-collapse: collapse; font-size: 13px; text-align: left; }
th { font-weight: 500; background: var(--wash); color: var(--muted); font-size: 11px; }
td, th { padding: 14px; border-bottom: 1px solid var(--line); vertical-align: top; overflow-wrap: anywhere; }
tbody tr:hover { background: #faf8fb; }
td.numeric { font-variant-numeric: tabular-nums; white-space: nowrap; font-weight: 600; font-size: 16px; }
thead { display: table-header-group; }
.model-panel { border: 1px solid var(--line); border-radius: 6px; overflow: hidden; }
.graph-scroll { overflow: auto; background-color: white; background-image: radial-gradient(#d9d4dd .7px, transparent .7px); background-size: 12px 12px; }
.node-body { fill: #fff; stroke: var(--accent); stroke-width: 1; }
.node-header, .network-arrow { fill: var(--accent); }
.node-port { fill: white; stroke: var(--accent); stroke-width: 1; }
.edge-path { stroke: var(--accent); stroke-width: 1; fill: none; stroke-linejoin: round; }
.edge-hit { stroke: transparent; stroke-width: 18; fill: none; }
.legend { font-size: 11px; color: var(--muted); border-top: 1px solid var(--line); background: #fff; }
.detail { overflow-wrap: anywhere; scroll-margin-top: 88px; }
.detail p { margin-top: 7px; color: var(--muted); line-height: 1.65; font-size: 13px; }
.detail-kicker { font-size: 11px; color: var(--accent); font-weight: 600; margin-bottom: 4px; }
.process-header h3 { font-family: var(--display); font-size: clamp(20px,2.2vw,30px); line-height: 1.35; }
.exchange-table { margin-top: 13px; table-layout: auto; font-size: 13px; }
.exchange-table caption { text-align: left; color: var(--accent); font-weight: 600; padding: 4px 7px; background: var(--accent-wash); }
.exchange-table :is(th,td) { background: none; padding: 6px 7px; }
.exchange-table thead th { font-size: 11px; }
.exchange-table th[scope=row] { color: var(--ink); font-weight: 400; }
.exchange-table th[scope=row] small { font-size: 11px; color: var(--muted); display: block; }
.exchange-table td[colspan] { color: var(--muted); }
.exchange-table :is(td,th):nth-child(2) { text-align: right; }
.exchange-amount { white-space: nowrap; font-variant-numeric: tabular-nums; }
.exchange-unit { white-space: nowrap; }
.reference-table thead { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); }
.reference-table :is(th,td) { font-weight: 600; }
.exchange-link { color: inherit; text-decoration-color: #94779f; text-decoration-thickness: 1px; }
.exchange-link:hover, .exchange-link[aria-current] { color: var(--accent); }
.exchange-current { background: var(--accent-wash); box-shadow: inset 2px 0 var(--accent); }
.exchange-links { margin: 4px 0 0; padding-inline-start: 16px; }
.connection-route { display: flex; flex-wrap: wrap; gap: 5px 8px; font-size: 12px; margin-top: 4px; }
.connection-amount { color: var(--ink) !important; font-variant-numeric: tabular-nums; font-weight: 600; }
.process-catalog { margin-top: 13px; }
.catalog-toggle { border: 0; color: var(--accent); padding: 4px 0; border-radius: 0; font-weight: 600; font-size: 13px; }
.catalog-toggle:hover { background: none; text-decoration: underline; }
.catalog-toggle[aria-expanded=false] .catalog-close-label, .catalog-toggle[aria-expanded=true] .catalog-open-label { display: none; }
.catalog-toggle > span::after { content: " ›"; }
:where(.catalog-toggle) .localized { display: inline; }
.catalog-content .detail { padding: 15px 0; border-top: 1px solid var(--line); }
.catalog-heading { margin: 14px 0 8px; }
@media screen {
  .catalog-toggle[aria-expanded=false] + .catalog-content { display: none; }
}
.sources { padding-left: 20px; margin-bottom: 0; }
.sources li { padding-left: 8px; margin-bottom: 22px; scroll-margin-top: 100px; }
.sources li::marker { color: var(--accent); font-weight: 600; font-variant-numeric: tabular-nums; }
.sources li:target { background: var(--accent-wash); }
.sources strong { font-size: 13px; font-weight: 600; }
.sources p { font-size: 12px; color: var(--muted); margin-top: 7px; }
.source-url { font-size: 12px; }
.limitations { padding-left: 18px; font-size: 13px; }
.limitations li { margin-bottom: 14px; padding-left: 4px; }
.limitations li::marker { color: var(--accent); }
@media(max-width:1000px) {
  .layout { grid-template-columns: 140px minmax(0,1fr); gap: 24px; }
}
@media(max-width:760px) {
  .toolbar { padding: 12px 16px; gap: 8px; flex-wrap: wrap; }
  .brand { width: 100%; margin-bottom: 4px; }
  .toolbar > label { margin-right: auto; }
  :root { --page-gutter: 16px; }
  .page { padding-bottom: 32px; }
  .hero::before { inset-inline-start: 0; opacity: .44; background-position: 64% 48%; mask-image: linear-gradient(102deg, transparent, #000 76%); }
  .cover-copy { min-height: 245px; }
  .cover-copy > :is(h1, .subtitle) { width: min(94%, 560px); }
  .layout { display: block; margin-top: 24px; }
  .toc { position: static; max-height: none; display: flex; flex-wrap: wrap; margin-bottom: 22px; gap: 4px; }
  .toc-title { width: 100%; padding-left: 0; margin-bottom: 6px; }
  .toc a { padding: 6px 10px; }
  .section { padding: 0 0 24px; }
  h2 { font-size: 22px; margin-bottom: 20px; }
  .legend { padding: 10px; }
  .table-controls label { display: block; }
  .table-controls label > .localized { flex-shrink: 0; white-space: nowrap; }
  .table-controls input { max-width: 170px; }
  td, th { padding: 10px 8px; }

}
@page { size: A4; margin: 16mm; }
@media print {
  * { -webkit-print-color-adjust: exact; print-color-adjust: exact; }
  :root, body { background: white; font-size: 10pt; }
  .toolbar, .toc, .table-controls, .catalog-toggle { display: none!important; }
  .page { padding: 0; max-width: none; }
  .layout { display: block; margin-top: 20px; }
  .hero { break-inside: avoid; }
  .hero::before { inset-inline-start: 24%; opacity: .58; }
  .cover-copy { min-height: 0; padding: 12mm 8mm; }
  .cover-copy > :is(h1, .subtitle) { width: 75%; }
  h1 { font-size: 27pt; }
  h2 { font-size: 17pt; break-after: avoid; }
  .section { border: 0; border-radius: 0; padding: 20px 0; margin: 0; break-inside: auto; border-bottom: 1px solid var(--line); }
  .table-wrap, .graph-scroll { overflow: visible; }
  .model-panel { break-inside: avoid; }
  .graph-scroll { background-image: none; }
  .process-header, .exchange-table caption { break-after: avoid; }
  .exchange-table thead th { background: white; }
  tr { break-inside: avoid; }
  tr[hidden] { display: table-row!important; }
  a { color: inherit; }
  .source-url { display: block; font-size: 9pt; }
  p, li { orphans: 3; widows: 3; }
}

.official-logo { width: 34px; height: 34px; object-fit: contain; flex: none; }
.result-summary { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(238px, 100%), 1fr)); border-bottom: 1px solid var(--line); }
.result-tile { display: grid; grid-template-columns: fit-content(58%) minmax(0, 1fr); align-items: baseline; gap: 3px 16px; padding: 21px 0 22px; }
.result-tile + .result-tile { border-left: 1px solid var(--line); padding-left: 20px; }
.result-label { color: var(--ink); font-family: var(--display); font-size: clamp(17px,2.15vw,25px); font-weight: 600; }
.result-context { color: var(--muted); font-size: 13px; }
.result-number { grid-column: 1 / -1; color: var(--accent); font-size: clamp(38px,6vw,70px); line-height: 1.1; font-variant-numeric: tabular-nums; font-weight: 600; overflow-wrap: anywhere; }
.result-number > span { font-size: clamp(15px,2.1vw,24px); font-weight: 500; }
.analysis-heading, .analysis-total { display: flex; justify-content: space-between; gap: 12px; align-items: baseline; color: var(--muted); font-size: 12px; }
.analysis-heading { padding: 9px 0; border-bottom: 1px solid var(--line); }
.analysis-total { justify-content: flex-end; margin-top: 10px; flex-wrap: wrap; }
.analysis-rows { list-style: none; padding: 0; margin: 0; }
.analysis-row { display: grid; grid-template-columns: minmax(0, 1fr) minmax(0, 1.2fr) minmax(65px, auto); gap: 14px; align-items: center; padding: 11px 0; border-bottom: 1px solid var(--line); }
.analysis-label, .analysis-value { font-size: 13px; overflow-wrap: anywhere; }
.analysis-label > small, .analysis-value > small { display: block; font-size: 11px; color: var(--muted); margin-top: 3px; }
.analysis-value { text-align: right; font-variant-numeric: tabular-nums; }
.analysis-track { position: relative; height: 14px; background: var(--accent-wash); border-radius: 3px; }
.analysis-track.signed { background: linear-gradient(90deg, var(--accent-wash) calc(50% - .5px), #a28cac calc(50% - .5px), #a28cac calc(50% + .5px), var(--accent-wash) calc(50% + .5px)); }
.analysis-bar { position: absolute; inset-block: 0; background: #724281; border-radius: 2px; }
.analysis-bar.negative { background: #aa88b9; }
@media (max-width: 500px) {
  .brand { width: auto; gap: 7px; }
  .brand-divider, .brand .localized, .toolbar > label { display: none; }
  .official-logo { width: 27px; height: 27px; }
  .analysis-row { gap: 8px; }
  .result-tile { grid-template-columns: 1fr; }
  .result-context { font-size: 12px; }
}
@media print {
  .result-summary, .analysis-row { break-inside: avoid; }
  .result-number { font-size: 20pt; }
  .result-tile { padding: 12px 0; }
}
.network-panel { container: model-viewer / inline-size; --workspace-height: clamp(440px, 74vh, 660px); }
.network-canvas { position: relative; min-width: 0; }
.network-controls { position: absolute; bottom: 12px; right: 13px; z-index: 1; display: flex; align-items: center; gap: 7px; }
.network-panel [hidden] { display: none; }
.network-legend { display: none; }
[data-network-ready] .network-legend { display: block; }
.network-controls :is(button, output) { padding: 3px 8px; color: #fff; background: var(--accent); border: 1px solid var(--accent); border-radius: 4px; text-align: center; min-height: 27px; font-size: 11px; }
.network-controls button:hover { background: #734584; }
.network-controls output { min-width: 36px; font-variant-numeric: tabular-nums; }
.network-workspace { display: grid; grid-template-columns: minmax(0, 1fr); }
.network-viewport {
  display: flex;
  flex-direction: column;
  justify-content: safe center;
  height: var(--workspace-height);
  min-width: 0;
  overflow: auto;
  cursor: grab;
  touch-action: pan-x pan-y;
  background: #fff radial-gradient(#e4dee7 .65px, transparent .65px) 0 0 / 10px 10px;
  scrollbar-width: thin;
}
.network-dragging { cursor: grabbing; user-select: none; }
.network-svg { display: block; flex: none; margin-inline: auto; }
.network-svg a { text-decoration: none; cursor: pointer; }
.network-node-title { color: #fff; font-size: 14px; line-height: 26px; }
.network-node-title, .network-port-label, :is(.network-node-title, .network-port-label) .localized { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.network-node-directions { display: flex; justify-content: space-between; padding: 0 10px; }
.network-node-directions > span { padding: 0 10px; border: 1px solid #ddd8e0; border-radius: 4px; background: #fff; color: #37303a; font-size: 12px; line-height: 18px; }
.network-port-label { color: var(--muted); font-size: 13px; line-height: 18px; }
.network-port-label.right { text-align: right; color: var(--accent); }
.network-reference { color: var(--accent); font-size: 21px; line-height: 22px; }
.network-node.network-related .node-body { fill: #faf6fc; }
.network-node[data-process-kind=background] .node-header { fill: #ede3f2; }
.network-node[data-process-kind=background] .network-node-title { color: var(--accent); }
.network-node[data-process-kind=background] .node-body { fill: #fbf8fc; stroke: #a589b0; }
.network-node[data-process-kind=background].network-related .node-body { fill: #f5edf8; }
.network-node[data-process-kind=background]:is(:hover, :focus-visible, .network-active) .node-body { stroke: var(--accent); }
.network-node:hover .node-body, .network-node.network-active .node-body, .network-node:focus-visible .node-body { stroke-width: 2; }
.network-edge:hover .edge-path, .network-edge.network-active .edge-path, .network-edge:focus-visible .edge-path { stroke-width: 2.4; }
.network-node .node-port { pointer-events: none; }
.network-edge-label { width: 100%; height: 100%; }
.network-visually-hidden { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); white-space: nowrap; }
.network-inspector { min-width: 0; max-height: var(--workspace-height); overflow: auto; border-top: 1px solid var(--line); background: #fdfbfd; padding: 18px clamp(14px, 1.5vw, 24px); }
.network-inspector .process-header h3 { font-size: 22px; }
.network-inspector .process-detail + .connection { border-top: 1px solid var(--line); margin-top: 13px; padding-top: 9px; }
.network-inspector :where(.connection-route a) .localized { display: inline; }
.network-legend { padding: 8px 14px; }
@container model-viewer (min-width: 660px) {
  .network-workspace:has(.network-inspector:not([hidden])) { grid-template-columns: minmax(0, 1fr) clamp(270px, 34cqi, 380px); }
  .network-inspector { border-top: 0; border-inline-start: 1px solid var(--line); overscroll-behavior-y: contain; }
}
.network-dialog { padding: 0; border: 0; background: transparent; width: calc(100vw - 28px); max-width: none; max-height: none; }
.network-dialog::backdrop { background: rgba(38, 22, 44, .52); }
.network-dialog .network-panel { width: 100%; }
.network-dialog .network-viewport, .network-dialog .network-inspector { height: calc(100dvh - 125px); max-height: none; }
@media (max-width: 720px) {
  .network-viewport { height: 300px; }
  .network-inspector { max-height: none; }
}
@container model-viewer (width < 660px) {
  .network-dialog .network-viewport { height: 42dvh; min-height: 140px; }
  .network-dialog .network-inspector { height: auto; max-height: 37dvh; }
}
@media print {
  .network-panel[data-network-ready] .network-workspace { display: block; }
  .network-controls, .network-inspector, .network-legend, .network-dialog { display: none !important; }
  .network-viewport { display: block; height: auto; overflow: visible; background: white; }
  .network-svg { width: 100% !important; height: auto !important; max-height: 125mm; }
}
"#;

const REPORT_BROWSER: &str = r##"(() => {
  const language = document.querySelector('#report-language');
  const updateLanguage = () => {
    document.documentElement.dataset.language = language.value;
    document.documentElement.lang = language.value;
    document.title = document.querySelector('h1').innerText;
    for (const element of document.querySelectorAll('[data-label-en]')) {
      element.setAttribute('aria-label', language.value === 'zh' ? element.dataset.labelZh : element.dataset.labelEn);
    }
  };
  language.addEventListener('change', updateLanguage);
  updateLanguage();
  document.querySelector('#report-print').addEventListener('click', () => window.print());
  for (const block of document.querySelectorAll('[data-table]')) {
    const input = block.querySelector('input');
    input.addEventListener('input', () => {
      const query = input.value.toLocaleLowerCase();
      let visible = 0;
      const rows = block.querySelectorAll('tbody tr');
      for (const row of rows) {
        row.hidden = !row.textContent.toLocaleLowerCase().includes(query);
        if (!row.hidden) visible++;
      }
      block.querySelector('[role=status]').textContent = visible + ' / ' + rows.length;
    });
  }
  document.documentElement.dataset.interactive = 'ready';
  const panel = document.querySelector('.network-panel');
  if (!panel) return;
  const viewport = panel.querySelector('.network-viewport');
  const graph = panel.querySelector('.network-svg');
  const inspector = panel.querySelector('.network-inspector');
  const controls = panel.querySelector('.network-controls');
  const zoomLabel = panel.querySelector('.network-zoom');
  const expand = panel.querySelector('.network-expand');
  const model = document.getElementById('model');
  const catalog = model.querySelector('.process-catalog');
  const catalogToggle = catalog.querySelector('.catalog-toggle');
  const dialog = document.createElement('dialog');
  const anchor = document.createComment('model viewer');
  const width = Number(graph.getAttribute('width'));
  const height = Number(graph.getAttribute('height'));
  let zoom = 1;
  let drag;
  dialog.className = 'network-dialog';
  dialog.setAttribute('aria-labelledby', 'network-title');
  panel.querySelector('.network-title').id = 'network-title';
  panel.before(anchor);
  document.body.append(dialog);

  function selection(id, rowLink) {
    const detail = document.getElementById(id);
    if (!detail?.classList.contains('detail') || !model.contains(detail)) return false;

    const { fromNode, fromExchange, toNode, toExchange } = detail.dataset;
    const current = inspector.dataset.node;
    const clickedExchange = rowLink?.closest('tr').dataset.exchangeId;
    const keepSource = current === 'node-' + fromNode && clickedExchange === fromExchange && Boolean(clickedExchange);
    const nodeId = toNode ? 'node-' + (keepSource ? fromNode : toNode) : id;
    const exchangeId = keepSource ? fromExchange : toExchange;
    const process = document.getElementById(nodeId);
    const copy = process.cloneNode(true);
    copy.removeAttribute('id');
    copy.removeAttribute('tabindex');
    inspector.dataset.node = nodeId;
    inspector.replaceChildren(copy);
    inspector.scrollTop = 0;

    for (const link of graph.querySelectorAll('a')) {
      const href = link.getAttribute('href');
      const selected = href === '#' + id || (toNode && href === '#' + nodeId);
      const connected = toNode && !selected && href === '#node-' + (keepSource ? toNode : fromNode);
      link.classList.toggle('network-active', Boolean(selected));
      link.classList.toggle('network-related', Boolean(connected));
      if (selected) link.setAttribute('aria-current', 'true');
      else link.removeAttribute('aria-current');
    }
    if (exchangeId) {
      const row = copy.querySelector('[data-exchange-id="' + exchangeId + '"]');
      const active = row.querySelector('a[href="#' + id + '"]');
      row.classList.add('exchange-current');
      active.setAttribute('aria-current', 'true');
      const connection = detail.cloneNode(true);
      connection.removeAttribute('id');
      connection.removeAttribute('tabindex');
      inspector.append(connection);
      if (rowLink) active.focus({ preventScroll: true });
      const lowerEdge = row.getBoundingClientRect().bottom - inspector.getBoundingClientRect().bottom;
      if (lowerEdge > 0) inspector.scrollTop += lowerEdge + 12;
    }
    return true;
  }

  function revealConnection(id) {
    const edge = graph.querySelector('a[href="#' + id + '"] foreignObject');
    const position = edge.getBoundingClientRect();
    const view = viewport.getBoundingClientRect();
    if (position.left < view.left || position.right > view.right || position.top < view.top || position.bottom > view.bottom) {
      viewport.scrollBy(position.left - view.left - view.width / 2, position.top - view.top - view.height / 2);
    }
  }

  function scale(next, center) {
    const available = viewport.clientWidth;
    const x = (viewport.scrollLeft + available / 2) / zoom;
    const y = (viewport.scrollTop + viewport.clientHeight / 2) / zoom;
    zoom = Math.min(2.5, Math.max(0.01, next));
    graph.style.width = width * zoom + 'px';
    graph.style.height = height * zoom + 'px';
    zoomLabel.textContent = Math.round(zoom * 100) + '%';
    if (center) viewport.scrollTo(x * zoom - available / 2, y * zoom - viewport.clientHeight / 2);
  }

  function fit() {
    scale(Math.min(1, (viewport.clientWidth - 4) / width, (viewport.clientHeight - 4) / height), false);
    viewport.scrollTo(0, 0);
  }

  function openOrClose() {
    if (dialog.open) {
      dialog.close();
      return;
    }
    dialog.append(panel);
    dialog.showModal();
    panel.querySelector('.network-open').hidden = true;
    panel.querySelector('.network-close').hidden = false;
    fit();
  }

  function restorePanel() {
    if (panel.parentElement !== dialog) return;
    anchor.after(panel);
    panel.querySelector('.network-open').hidden = false;
    panel.querySelector('.network-close').hidden = true;
    expand.focus({ preventScroll: true });
    fit();
  }
  dialog.addEventListener('close', restorePanel);
  expand.addEventListener('click', openOrClose);

  controls.addEventListener('click', event => {
    const action = event.target.closest('button')?.dataset.zoom;
    if (action === 'fit') fit();
    if (action === 'in') scale(zoom * 1.25, true);
    if (action === 'out') scale(zoom / 1.25, true);
  });

  viewport.addEventListener('pointerdown', event => {
    if (event.button !== 0 || event.target.closest('a')) return;
    drag = { x: event.clientX, y: event.clientY, left: viewport.scrollLeft, top: viewport.scrollTop };
    viewport.setPointerCapture(event.pointerId);
    viewport.classList.add('network-dragging');
  });
  viewport.addEventListener('pointermove', event => {
    if (!drag) return;
    viewport.scrollTo(drag.left + drag.x - event.clientX, drag.top + drag.y - event.clientY);
  });
  viewport.addEventListener('lostpointercapture', () => {
    drag = undefined;
    viewport.classList.remove('network-dragging');
  });

  // Contribution links, diagram links and detail links use the same report anchors.
  document.addEventListener('click', event => {
    const source = event.target.closest('.network-inspector a[href^="#source-"]');
    if (source && dialog.open) {
      dialog.close();
      restorePanel();
    }
    const link = event.target.closest('a[href^="#node-"], a[href^="#edge-"]');
    if (!link || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return;
    const id = link.getAttribute('href').slice(1);
    const insidePanel = panel.contains(link);
    const rowLink = link.classList.contains('exchange-link') && inspector.contains(link) ? link : undefined;
    if (!selection(id, rowLink)) return;
    event.preventDefault();
    if (link.classList.contains('exchange-link')) revealConnection(id);
    if (!insidePanel) {
      model.scrollIntoView({ block: 'start' });
      inspector.focus({ preventScroll: true });
    }
  });

  inspector.tabIndex = -1;
  inspector.setAttribute('aria-live', 'polite');
  catalogToggle.addEventListener('click', () => {
    catalogToggle.setAttribute('aria-expanded', String(catalogToggle.getAttribute('aria-expanded') !== 'true'));
  });
  catalogToggle.setAttribute('aria-expanded', 'false');
  catalogToggle.hidden = false;
  inspector.hidden = false;
  controls.hidden = false;
  panel.dataset.networkReady = 'true';
  if (!selection(location.hash.slice(1))) selection(catalog.dataset.defaultProcess);
  fit();
  window.addEventListener('resize', fit);
  window.addEventListener('beforeprint', () => {
    if (!dialog.open) return;
    dialog.close();
    restorePanel();
  });
})();"##;

// --- Data types ---

#[derive(Clone)]
enum ReportText {
    Plain(String),
    Bilingual(Vec<(String, String)>),
}

enum ReportCell {
    Text(ReportText),
    Number(f64),
}

struct ReportTable {
    columns: Vec<ReportText>,
    rows: Vec<Vec<ReportCell>>,
}

struct ReportSection {
    title: ReportText,
    body: Option<ReportText>,
    sources: Vec<String>,
    table: Option<ReportTable>,
}

#[derive(Clone)]
struct ReportExchange {
    id: String,
    label: ReportText,
    amount: f64,
    unit: String,
    reference: bool,
    note: Option<ReportText>,
}

#[derive(Clone)]
enum ReportFlow {
    Text(ReportText),
    Exchange(ReportExchange),
}

#[derive(Clone)]
struct ReportNode {
    id: String,
    label: ReportText,
    kind: String,
    details: Option<ReportText>,
    inputs: Vec<ReportFlow>,
    outputs: Vec<ReportFlow>,
    sources: Vec<String>,
}

#[derive(Clone)]
struct ReportEdge {
    id: String,
    from: String,
    to: String,
    label: ReportText,
    amount: Option<f64>,
    unit: Option<String>,
    details: Option<ReportText>,
    exchanges: Option<(String, String)>,
}

struct ReportModel {
    nodes: Vec<ReportNode>,
    edges: Vec<ReportEdge>,
    reference_node_id: Option<String>,
}

struct ReportResultItem {
    label: ReportText,
    value: f64,
    unit: String,
    method: Option<ReportText>,
    context: Option<ReportText>,
    summary: Option<bool>,
}

struct ReportContributionItem {
    label: ReportText,
    value: f64,
    node_id: Option<String>,
}

struct ReportContribution {
    title: ReportText,
    sources: Vec<String>,
    unit: String,
    total: Option<f64>,
    items: Vec<ReportContributionItem>,
}

struct ReportScenario {
    label: ReportText,
    value: f64,
    description: Option<ReportText>,
}

struct ReportSensitivity {
    title: ReportText,
    sources: Vec<String>,
    unit: String,
    baseline: f64,
    scenarios: Vec<ReportScenario>,
}

struct ReportAnalysis {
    contributions: Vec<ReportContribution>,
    sensitivity: Vec<ReportSensitivity>,
}

struct ReportInterpretation {
    body: ReportText,
    sources: Vec<String>,
}

struct ReportSource {
    id: String,
    title: ReportText,
    url: Option<String>,
    note: Option<ReportText>,
}

struct ResearchReport {
    title: ReportText,
    subtitle: Option<ReportText>,
    language: String,
    sections: Vec<ReportSection>,
    model: Option<ReportModel>,
    results: Vec<ReportResultItem>,
    analysis: Option<ReportAnalysis>,
    interpretation: Option<ReportInterpretation>,
    sources: Vec<ReportSource>,
    limitations: Vec<ReportText>,
}

// --- Parsing & validation ---

fn invalid(at: &str, expected: &str) -> AppError {
    AppError::input(
        "REPORT_INPUT_INVALID",
        format!("{at}: expected {expected}."),
    )
}

fn require_obj<'a>(
    value: Option<&'a Value>,
    at: &str,
    keys: &[&str],
) -> Result<&'a Map<String, Value>, AppError> {
    let Some(obj) = value.and_then(Value::as_object) else {
        return Err(invalid(at, "an object"));
    };
    for k in obj.keys() {
        if !keys.contains(&k.as_str()) {
            return Err(invalid(
                &format!("{at}.{k}"),
                &format!("one of {}", keys.join(", ")),
            ));
        }
    }
    Ok(obj)
}

fn require_nonempty_str(value: Option<&Value>, at: &str) -> Result<String, AppError> {
    let Some(s) = value.and_then(Value::as_str) else {
        return Err(invalid(at, "nonempty text"));
    };
    if s.trim().is_empty() {
        return Err(invalid(at, "nonempty text"));
    }
    Ok(s.to_string())
}

fn parse_text(value: Option<&Value>, at: &str) -> Result<ReportText, AppError> {
    if let Some(Value::String(_)) = value {
        return Ok(ReportText::Plain(require_nonempty_str(value, at)?));
    }
    let obj = require_obj(value, at, &["en", "zh"])?;
    if obj.is_empty() {
        return Err(invalid(at, "text or an en/zh text pair"));
    }
    let mut entries = Vec::with_capacity(obj.len());
    for (k, v) in obj {
        let s = require_nonempty_str(Some(v), &format!("{at}.{k}"))?;
        entries.push((k.clone(), s));
    }
    Ok(ReportText::Bilingual(entries))
}

fn parse_opt_text(value: Option<&Value>, at: &str) -> Result<Option<ReportText>, AppError> {
    match value {
        None => Ok(None),
        Some(v) => Ok(Some(parse_text(Some(v), at)?)),
    }
}

fn parse_list<'a>(value: Option<&'a Value>, at: &str) -> Result<&'a [Value], AppError> {
    match value {
        None => Ok(&[]),
        Some(Value::Array(arr)) => Ok(arr.as_slice()),
        Some(_) => Err(invalid(at, "an array")),
    }
}

fn parse_number(value: Option<&Value>, at: &str) -> Result<f64, AppError> {
    let Some(n) = value.and_then(Value::as_f64).filter(|n| n.is_finite()) else {
        return Err(invalid(at, "a finite number"));
    };
    Ok(n)
}

fn is_valid_id(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.is_empty() || bytes.len() > 80 {
        return false;
    }
    bytes[0].is_ascii_alphanumeric()
        && bytes[1..]
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn parse_id(value: Option<&Value>, at: &str) -> Result<String, AppError> {
    let s = require_nonempty_str(value, at)?;
    if !is_valid_id(&s) {
        return Err(invalid(
            at,
            "an ID with letters, digits, underscores or hyphens (1–80 characters)",
        ));
    }
    Ok(s)
}

fn assert_unique(ids: &[String], at: &str) -> Result<(), AppError> {
    let mut seen = BTreeSet::new();
    for id in ids {
        if !seen.insert(id.as_str()) {
            return Err(invalid(at, "unique IDs"));
        }
    }
    Ok(())
}

fn parse_flows(value: Option<&Value>, at: &str) -> Result<Vec<ReportFlow>, AppError> {
    let items = parse_list(value, at)?;
    let mut out = Vec::with_capacity(items.len());
    for (i, item) in items.iter().enumerate() {
        let p = format!("{at}[{i}]");
        if item.as_object().is_none_or(|o| !o.contains_key("id")) {
            out.push(ReportFlow::Text(parse_text(Some(item), &p)?));
            continue;
        }
        let ex = require_obj(
            Some(item),
            &p,
            &["id", "label", "amount", "unit", "reference", "note"],
        )?;
        let reference = match ex.get("reference") {
            None => false,
            Some(Value::Bool(b)) => *b,
            Some(_) => return Err(invalid(&format!("{p}.reference"), "a boolean")),
        };
        out.push(ReportFlow::Exchange(ReportExchange {
            id: parse_id(ex.get("id"), &format!("{p}.id"))?,
            label: parse_text(ex.get("label"), &format!("{p}.label"))?,
            amount: parse_number(ex.get("amount"), &format!("{p}.amount"))?,
            unit: require_nonempty_str(ex.get("unit"), &format!("{p}.unit"))?,
            reference,
            note: parse_opt_text(ex.get("note"), &format!("{p}.note"))?,
        }));
    }
    Ok(out)
}

fn exchange_ids(flows: &[ReportFlow]) -> Vec<String> {
    flows
        .iter()
        .filter_map(|f| match f {
            ReportFlow::Exchange(e) => Some(e.id.clone()),
            ReportFlow::Text(_) => None,
        })
        .collect()
}

fn parse_refs(
    value: Option<&Value>,
    at: &str,
    source_ids: &BTreeSet<String>,
) -> Result<Vec<String>, AppError> {
    let items = parse_list(value, at)?;
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let key = parse_id(Some(item), at)?;
        if !source_ids.contains(&key) {
            return Err(invalid(at, "a declared source ID"));
        }
        out.push(key);
    }
    Ok(out)
}

fn parse_analysis(
    value: Option<&Value>,
    node_ids: &BTreeSet<String>,
    source_ids: &BTreeSet<String>,
) -> Result<Option<ReportAnalysis>, AppError> {
    let Some(v) = value else {
        return Ok(None);
    };
    let analysis = require_obj(Some(v), "analysis", &["contributions", "sensitivity"])?;
    let mut contributions = Vec::new();
    for (i, cval) in parse_list(analysis.get("contributions"), "analysis.contributions")?
        .iter()
        .enumerate()
    {
        let at = format!("analysis.contributions[{i}]");
        let block = require_obj(
            Some(cval),
            &at,
            &["title", "unit", "total", "items", "sources"],
        )?;
        let mut items = Vec::new();
        for (j, ival) in parse_list(block.get("items"), &format!("{at}.items"))?
            .iter()
            .enumerate()
        {
            let iat = format!("{at}.items[{j}]");
            let item = require_obj(Some(ival), &iat, &["label", "value", "nodeId"])?;
            let node_id = match item.get("nodeId") {
                None => None,
                Some(nv) => {
                    let nid = parse_id(Some(nv), &format!("{iat}.nodeId"))?;
                    if !node_ids.contains(&nid) {
                        return Err(invalid(
                            &format!("{iat}.nodeId"),
                            "a declared model node ID",
                        ));
                    }
                    Some(nid)
                }
            };
            items.push(ReportContributionItem {
                label: parse_text(item.get("label"), &format!("{iat}.label"))?,
                value: parse_number(item.get("value"), &format!("{iat}.value"))?,
                node_id,
            });
        }
        if items.is_empty() {
            return Err(invalid(&format!("{at}.items"), "at least one contribution"));
        }
        let total = match block.get("total") {
            None => None,
            Some(tv) => Some(parse_number(Some(tv), &format!("{at}.total"))?),
        };
        contributions.push(ReportContribution {
            title: parse_text(block.get("title"), &format!("{at}.title"))?,
            sources: parse_refs(block.get("sources"), &format!("{at}.sources"), source_ids)?,
            unit: require_nonempty_str(block.get("unit"), &format!("{at}.unit"))?,
            total,
            items,
        });
    }
    let mut sensitivity = Vec::new();
    for (i, sval) in parse_list(analysis.get("sensitivity"), "analysis.sensitivity")?
        .iter()
        .enumerate()
    {
        let at = format!("analysis.sensitivity[{i}]");
        let block = require_obj(
            Some(sval),
            &at,
            &["title", "unit", "baseline", "scenarios", "sources"],
        )?;
        let mut scenarios = Vec::new();
        for (j, scval) in parse_list(block.get("scenarios"), &format!("{at}.scenarios"))?
            .iter()
            .enumerate()
        {
            let sat = format!("{at}.scenarios[{j}]");
            let sc = require_obj(Some(scval), &sat, &["label", "value", "description"])?;
            scenarios.push(ReportScenario {
                label: parse_text(sc.get("label"), &format!("{sat}.label"))?,
                value: parse_number(sc.get("value"), &format!("{sat}.value"))?,
                description: parse_opt_text(sc.get("description"), &format!("{sat}.description"))?,
            });
        }
        if scenarios.is_empty() {
            return Err(invalid(&format!("{at}.scenarios"), "at least one scenario"));
        }
        sensitivity.push(ReportSensitivity {
            title: parse_text(block.get("title"), &format!("{at}.title"))?,
            sources: parse_refs(block.get("sources"), &format!("{at}.sources"), source_ids)?,
            unit: require_nonempty_str(block.get("unit"), &format!("{at}.unit"))?,
            baseline: parse_number(block.get("baseline"), &format!("{at}.baseline"))?,
            scenarios,
        });
    }
    Ok(Some(ReportAnalysis {
        contributions,
        sensitivity,
    }))
}

fn parse_research_report(input: &Value) -> Result<ResearchReport, AppError> {
    let r = require_obj(
        Some(input),
        "report",
        &[
            "title",
            "subtitle",
            "language",
            "sections",
            "model",
            "results",
            "analysis",
            "interpretation",
            "sources",
            "limitations",
        ],
    )?;
    let language = match r.get("language") {
        None => "zh".to_string(),
        Some(Value::String(s)) if matches!(s.as_str(), "en" | "zh") => s.clone(),
        _ => return Err(invalid("language", "en or zh")),
    };
    let mut sources = Vec::new();
    for (i, sv) in parse_list(r.get("sources"), "sources")?.iter().enumerate() {
        let at = format!("sources[{i}]");
        let s = require_obj(Some(sv), &at, &["id", "title", "url", "note"])?;
        let url = match s.get("url") {
            None => None,
            Some(uv) => {
                let raw = require_nonempty_str(Some(uv), &format!("{at}.url"))?;
                let parsed = Url::parse(&raw)
                    .map_err(|_| invalid(&format!("{at}.url"), "an absolute HTTP(S) URL"))?;
                if !matches!(parsed.scheme(), "https" | "http")
                    || !parsed.username().is_empty()
                    || parsed.password().is_some()
                {
                    return Err(invalid(
                        &format!("{at}.url"),
                        "an HTTP(S) URL without credentials",
                    ));
                }
                Some(raw)
            }
        };
        sources.push(ReportSource {
            id: parse_id(s.get("id"), &format!("{at}.id"))?,
            title: parse_text(s.get("title"), &format!("{at}.title"))?,
            url,
            note: parse_opt_text(s.get("note"), &format!("{at}.note"))?,
        });
    }
    let src_id_vec: Vec<String> = sources.iter().map(|s| s.id.clone()).collect();
    assert_unique(&src_id_vec, "sources")?;
    let source_ids: BTreeSet<String> = src_id_vec.into_iter().collect();

    let interpretation = match r.get("interpretation") {
        None => None,
        Some(iv) => {
            let obj = require_obj(Some(iv), "interpretation", &["body", "sources"])?;
            Some(ReportInterpretation {
                body: parse_text(obj.get("body"), "interpretation.body")?,
                sources: parse_refs(obj.get("sources"), "interpretation.sources", &source_ids)?,
            })
        }
    };

    let mut sections = Vec::new();
    for (i, sv) in parse_list(r.get("sections"), "sections")?
        .iter()
        .enumerate()
    {
        let at = format!("sections[{i}]");
        let s = require_obj(Some(sv), &at, &["title", "body", "sources", "table"])?;
        let table = match s.get("table") {
            None => None,
            Some(tv) => {
                let t = require_obj(Some(tv), &format!("{at}.table"), &["columns", "rows"])?;
                let mut columns = Vec::new();
                for cv in parse_list(t.get("columns"), &format!("{at}.table.columns"))? {
                    columns.push(parse_text(Some(cv), &format!("{at}.table.columns"))?);
                }
                if columns.is_empty() {
                    return Err(invalid(
                        &format!("{at}.table.columns"),
                        "at least one column",
                    ));
                }
                let mut rows = Vec::new();
                for rv in parse_list(t.get("rows"), &format!("{at}.table.rows"))? {
                    let cells = parse_list(Some(rv), &format!("{at}.table.row"))?;
                    if cells.len() != columns.len() {
                        return Err(invalid(&format!("{at}.table.row"), "one cell per column"));
                    }
                    let mut parsed_row = Vec::with_capacity(cells.len());
                    for cell in cells {
                        if let Some(n) = cell.as_f64() {
                            parsed_row.push(ReportCell::Number(n));
                        } else {
                            parsed_row.push(ReportCell::Text(parse_text(Some(cell), &at)?));
                        }
                    }
                    rows.push(parsed_row);
                }
                Some(ReportTable { columns, rows })
            }
        };
        sections.push(ReportSection {
            title: parse_text(s.get("title"), &format!("{at}.title"))?,
            body: parse_opt_text(s.get("body"), &format!("{at}.body"))?,
            sources: parse_refs(s.get("sources"), &format!("{at}.sources"), &source_ids)?,
            table,
        });
    }

    let model = match r.get("model") {
        None => None,
        Some(mv) => {
            let m = require_obj(Some(mv), "model", &["nodes", "edges", "referenceNodeId"])?;
            let mut nodes = Vec::new();
            for (i, nv) in parse_list(m.get("nodes"), "model.nodes")?
                .iter()
                .enumerate()
            {
                let at = format!("model.nodes[{i}]");
                let n = require_obj(
                    Some(nv),
                    &at,
                    &[
                        "id", "label", "kind", "details", "inputs", "outputs", "sources",
                    ],
                )?;
                let kind = match n.get("kind") {
                    None => "foreground".to_string(),
                    Some(Value::String(k)) if matches!(k.as_str(), "foreground" | "background") => {
                        k.clone()
                    }
                    _ => return Err(invalid(&format!("{at}.kind"), "foreground or background")),
                };
                let inputs = parse_flows(n.get("inputs"), &format!("{at}.inputs"))?;
                let outputs = parse_flows(n.get("outputs"), &format!("{at}.outputs"))?;
                let mut ex_ids = exchange_ids(&inputs);
                ex_ids.extend(exchange_ids(&outputs));
                assert_unique(&ex_ids, &format!("{at}.exchanges"))?;
                nodes.push(ReportNode {
                    id: parse_id(n.get("id"), &format!("{at}.id"))?,
                    label: parse_text(n.get("label"), &format!("{at}.label"))?,
                    kind,
                    details: parse_opt_text(n.get("details"), &format!("{at}.details"))?,
                    inputs,
                    outputs,
                    sources: parse_refs(n.get("sources"), &format!("{at}.sources"), &source_ids)?,
                });
            }
            if nodes.is_empty() {
                return Err(invalid("model.nodes", "at least one node"));
            }
            let node_id_list: Vec<String> = nodes.iter().map(|n| n.id.clone()).collect();
            assert_unique(&node_id_list, "model.nodes")?;
            let mut exchanges_by_node: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
            for node in &nodes {
                let mut set: BTreeSet<String> = exchange_ids(&node.inputs).into_iter().collect();
                set.extend(exchange_ids(&node.outputs));
                exchanges_by_node.insert(node.id.clone(), set);
            }
            let reference_node_id = match m.get("referenceNodeId") {
                None => None,
                Some(rv) => {
                    let rid = parse_id(Some(rv), "model.referenceNodeId")?;
                    if !exchanges_by_node.contains_key(&rid) {
                        return Err(invalid("model.referenceNodeId", "an existing node ID"));
                    }
                    Some(rid)
                }
            };
            let mut edges = Vec::new();
            for (i, ev) in parse_list(m.get("edges"), "model.edges")?
                .iter()
                .enumerate()
            {
                let at = format!("model.edges[{i}]");
                let e = require_obj(
                    Some(ev),
                    &at,
                    &[
                        "id",
                        "from",
                        "to",
                        "label",
                        "amount",
                        "unit",
                        "details",
                        "exchanges",
                    ],
                )?;
                let from = parse_id(e.get("from"), &format!("{at}.from"))?;
                let to = parse_id(e.get("to"), &format!("{at}.to"))?;
                let (Some(src_ex), Some(dst_ex)) =
                    (exchanges_by_node.get(&from), exchanges_by_node.get(&to))
                else {
                    return Err(invalid(&at, "existing from/to node IDs"));
                };
                let exchanges = match e.get("exchanges") {
                    None => None,
                    Some(exv) => {
                        let ends =
                            require_obj(Some(exv), &format!("{at}.exchanges"), &["from", "to"])?;
                        let sf = parse_id(ends.get("from"), &format!("{at}.exchanges.from"))?;
                        let st = parse_id(ends.get("to"), &format!("{at}.exchanges.to"))?;
                        if !src_ex.contains(&sf) {
                            return Err(invalid(
                                &format!("{at}.exchanges.from"),
                                "an exchange ID in the source node",
                            ));
                        }
                        if !dst_ex.contains(&st) {
                            return Err(invalid(
                                &format!("{at}.exchanges.to"),
                                "an exchange ID in the target node",
                            ));
                        }
                        Some((sf, st))
                    }
                };
                let amount = match e.get("amount") {
                    None => None,
                    Some(av) => Some(parse_number(Some(av), &format!("{at}.amount"))?),
                };
                let unit = match e.get("unit") {
                    None => None,
                    Some(uv) => Some(require_nonempty_str(Some(uv), &format!("{at}.unit"))?),
                };
                edges.push(ReportEdge {
                    id: parse_id(e.get("id"), &format!("{at}.id"))?,
                    from,
                    to,
                    label: parse_text(e.get("label"), &format!("{at}.label"))?,
                    amount,
                    unit,
                    details: parse_opt_text(e.get("details"), &format!("{at}.details"))?,
                    exchanges,
                });
            }
            let edge_id_list: Vec<String> = edges.iter().map(|e| e.id.clone()).collect();
            assert_unique(&edge_id_list, "model.edges")?;
            Some(ReportModel {
                nodes,
                edges,
                reference_node_id,
            })
        }
    };

    let mut results = Vec::new();
    for (i, rv) in parse_list(r.get("results"), "results")?.iter().enumerate() {
        let at = format!("results[{i}]");
        let v = require_obj(
            Some(rv),
            &at,
            &["label", "value", "unit", "method", "context", "summary"],
        )?;
        let summary = match v.get("summary") {
            None => None,
            Some(Value::Bool(b)) => Some(*b),
            Some(_) => return Err(invalid(&format!("{at}.summary"), "a boolean")),
        };
        results.push(ReportResultItem {
            label: parse_text(v.get("label"), &format!("{at}.label"))?,
            value: parse_number(v.get("value"), &format!("{at}.value"))?,
            unit: require_nonempty_str(v.get("unit"), &format!("{at}.unit"))?,
            method: parse_opt_text(v.get("method"), &format!("{at}.method"))?,
            context: parse_opt_text(v.get("context"), &format!("{at}.context"))?,
            summary,
        });
    }

    let node_ids: BTreeSet<String> = model
        .as_ref()
        .map(|m| m.nodes.iter().map(|n| n.id.clone()).collect())
        .unwrap_or_default();
    let analysis = parse_analysis(r.get("analysis"), &node_ids, &source_ids)?;

    let mut limitations = Vec::new();
    for lv in parse_list(r.get("limitations"), "limitations")? {
        limitations.push(parse_text(Some(lv), "limitations")?);
    }

    Ok(ResearchReport {
        title: parse_text(r.get("title"), "title")?,
        subtitle: parse_opt_text(r.get("subtitle"), "subtitle")?,
        language,
        sections,
        model,
        results,
        analysis,
        interpretation,
        sources,
        limitations,
    })
}

// --- HTML escaping, Base64, Intl.NumberFormat parity ---

fn base64_standard_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn escape_html(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

fn num_str(n: f64) -> String {
    if n == 0.0 {
        "0".to_string()
    } else {
        format_ecma_f64(n)
    }
}

fn add_thousands_grouping(int_digits: &str) -> String {
    let len = int_digits.len();
    if len <= 3 {
        return int_digits.to_string();
    }
    let mut out = String::with_capacity(len + len / 3);
    for (idx, ch) in int_digits.chars().enumerate() {
        if idx > 0 && (len - idx).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// Exact ECMA-402 `Intl.NumberFormat('en'/'zh', { maximumSignificantDigits, useGrouping })` formatter
/// using half-away-from-zero rounding on the exact decimal digits of `value`.
fn format_sig_digits(value: f64, max_sig: usize, use_grouping: bool) -> String {
    let negative = value.is_sign_negative();
    if value == 0.0 {
        return if negative {
            "-0".to_string()
        } else {
            "0".to_string()
        };
    }
    let abs_val = value.abs();
    // Exact decimal representation via Rust's shortest round-trip scientific notation (`{:e}`).
    let sci = format!("{abs_val:e}");
    let (mantissa, exp_str) = sci.split_once('e').unwrap();
    let mut exp: i32 = exp_str.parse().unwrap();
    let mut digits: Vec<u8> = mantissa
        .bytes()
        .filter(|b| b.is_ascii_digit())
        .map(|b| b - b'0')
        .collect();
    if digits.len() > max_sig {
        let round_up = digits[max_sig] >= 5;
        digits.truncate(max_sig);
        if round_up {
            let mut carry = 1u8;
            for d in digits.iter_mut().rev() {
                let s = *d + carry;
                if s >= 10 {
                    *d = 0;
                    carry = 1;
                } else {
                    *d = s;
                    carry = 0;
                    break;
                }
            }
            if carry > 0 {
                digits.insert(0, 1);
                digits.truncate(max_sig);
                exp += 1;
            }
        }
    }
    // Strip trailing zeros from significant digits.
    while digits.len() > 1 && *digits.last().unwrap() == 0 {
        digits.pop();
    }
    let (int_part, frac_part) = if exp < 0 {
        let zeros = (-exp - 1) as usize;
        let mut f = String::with_capacity(zeros + digits.len());
        for _ in 0..zeros {
            f.push('0');
        }
        for d in &digits {
            f.push((b'0' + *d) as char);
        }
        ("0".to_string(), f)
    } else {
        let int_len = (exp + 1) as usize;
        if digits.len() <= int_len {
            let mut ip = String::with_capacity(int_len);
            for d in &digits {
                ip.push((b'0' + *d) as char);
            }
            for _ in digits.len()..int_len {
                ip.push('0');
            }
            (ip, String::new())
        } else {
            let ip: String = digits[..int_len]
                .iter()
                .map(|d| (b'0' + *d) as char)
                .collect();
            let fp: String = digits[int_len..]
                .iter()
                .map(|d| (b'0' + *d) as char)
                .collect();
            (ip, fp)
        }
    };
    let grouped_int = if use_grouping {
        add_thousands_grouping(&int_part)
    } else {
        int_part
    };
    let sign = if negative { "-" } else { "" };
    if frac_part.is_empty() {
        format!("{sign}{grouped_int}")
    } else {
        format!("{sign}{grouped_int}.{frac_part}")
    }
}

fn round_to_precision_12(value: f64) -> f64 {
    let s = format_sig_digits(value, 12, false);
    s.parse::<f64>().unwrap()
}

fn render_localized(value: &ReportText) -> String {
    match value {
        ReportText::Plain(s) => escape_html(s),
        ReportText::Bilingual(entries) => {
            let single = entries.len() == 1;
            let mut out = String::new();
            for (lang, content) in entries {
                let only_attr = if single {
                    format!(" data-only=\" [{}]\"", lang.to_ascii_uppercase())
                } else {
                    String::new()
                };
                out.push_str(&format!(
                    "<span class=\"localized\" lang=\"{lang}\" data-language-text=\"{lang}\"{only_attr}>{}</span>",
                    escape_html(content)
                ));
            }
            out
        }
    }
}

fn ui(en: &str, zh: &str) -> String {
    render_localized(&ReportText::Bilingual(vec![
        ("en".to_string(), en.to_string()),
        ("zh".to_string(), zh.to_string()),
    ]))
}

// --- Analysis rendering ---

fn magnitude(values: &[f64]) -> f64 {
    let m = values.iter().fold(0.0_f64, |acc, v| acc.max(v.abs()));
    if m == 0.0 { 1.0 } else { m }
}

fn render_bar(value: f64, signed: bool) -> String {
    let width = value.abs() * if signed { 50.0 } else { 100.0 };
    let left = if signed {
        50.0 - if value < 0.0 { width } else { 0.0 }
    } else {
        0.0
    };
    let track_cls = if signed { " signed" } else { "" };
    let bar_cls = if value < 0.0 { " negative" } else { "" };
    format!(
        "<div class=\"analysis-track{track_cls}\" aria-hidden=\"true\"><span class=\"analysis-bar{bar_cls}\" style=\"left:{}%;width:{}%\"></span></div>",
        num_str(left),
        num_str(width)
    )
}

fn render_analysis_item(label: &str, value: f64, visual: &str, auxiliary: &str) -> String {
    let val_s = num_str(value);
    let readable = format_sig_digits(value, 5, false);
    let aux_html = if auxiliary.is_empty() {
        String::new()
    } else {
        format!("<small>{auxiliary}</small>")
    };
    format!(
        "<li class=\"analysis-row\"><div class=\"analysis-label\">{label}</div>{visual}<div class=\"analysis-value\"><data value=\"{val_s}\" title=\"{val_s}\">{}</data>{aux_html}</div></li>",
        escape_html(&readable)
    )
}

fn render_contributions(block: &ReportContribution) -> String {
    let vals: Vec<f64> = block.items.iter().map(|it| it.value).collect();
    let max = magnitude(&vals);
    let signed = block.items.iter().any(|it| it.value < 0.0);
    let show_share = block.total.is_some_and(|t| t != 0.0);
    let mut rows = String::new();
    for it in &block.items {
        let content = render_localized(&it.label);
        let linked = match &it.node_id {
            Some(nid) => {
                format!("<a href=\"#node-{nid}\" data-graph-link=\"node-{nid}\">{content}</a>")
            }
            None => content,
        };
        let share = if show_share {
            let ratio = (it.value / block.total.unwrap()) * 100.0;
            if ratio.is_finite() {
                format!("{}%", format_sig_digits(ratio, 3, false))
            } else {
                String::new()
            }
        } else {
            String::new()
        };
        let visual = render_bar(it.value / max, signed);
        rows.push_str(&render_analysis_item(&linked, it.value, &visual, &share));
    }
    let total_html = if show_share {
        format!(
            "<p class=\"analysis-total\">{} <span>{} {}</span></p>",
            ui("Total used for percentages", "占比计算基准"),
            escape_html(&num_str(block.total.unwrap())),
            escape_html(&block.unit)
        )
    } else {
        String::new()
    };
    format!(
        "<div class=\"analysis-heading\">{}<span>{}</span></div><ul class=\"analysis-rows\">{rows}</ul>{total_html}",
        ui("Contribution", "贡献"),
        escape_html(&block.unit)
    )
}

fn render_sensitivity(block: &ReportSensitivity) -> String {
    let mut all_vals = Vec::with_capacity(block.scenarios.len() + 1);
    all_vals.push(block.baseline);
    for sc in &block.scenarios {
        all_vals.push(sc.value);
    }
    let scale = magnitude(&all_vals);
    let base_scaled = block.baseline / scale;
    let offsets: Vec<f64> = block
        .scenarios
        .iter()
        .map(|sc| sc.value / scale - base_scaled)
        .collect();
    let max = magnitude(&offsets);
    let mut rows = String::new();
    for (idx, sc) in block.scenarios.iter().enumerate() {
        let delta = sc.value - block.baseline;
        let ratio = if block.baseline == 0.0 {
            f64::NAN
        } else {
            (delta / block.baseline.abs()) * 100.0
        };
        let sign = if delta > 0.0 { "+" } else { "" };
        let change = if ratio.is_finite() {
            format!("{sign}{}%", format_sig_digits(ratio, 3, false))
        } else if delta.is_finite() {
            format!(
                "Δ {sign}{} {}",
                escape_html(&num_str(round_to_precision_12(delta))),
                escape_html(&block.unit)
            )
        } else {
            String::new()
        };
        let mut content = render_localized(&sc.label);
        if let Some(ref desc) = sc.description {
            content.push_str(&format!("<small>{}</small>", render_localized(desc)));
        }
        let visual = render_bar(offsets[idx] / max, true);
        rows.push_str(&render_analysis_item(&content, sc.value, &visual, &change));
    }
    format!(
        "<div class=\"analysis-heading\">{}<span>{} {}</span></div><ul class=\"analysis-rows\">{rows}</ul>",
        ui("Baseline", "基准结果"),
        escape_html(&num_str(block.baseline)),
        escape_html(&block.unit)
    )
}

// --- Model graph & details rendering ---

#[derive(Clone, Copy, PartialEq, Eq)]
enum Side {
    Left,
    Right,
}

#[derive(Clone)]
struct Port {
    side: Side,
    row: usize,
    label: ReportText,
    id: Option<String>,
}

#[derive(Clone, Copy)]
struct Point {
    x: f64,
    y: f64,
}

struct LayoutNode {
    node: ReportNode,
    left_ports: Vec<Port>,
    right_ports: Vec<Port>,
    incoming: Vec<usize>,
    outgoing: Vec<usize>,
    depth: usize,
    x: f64,
    y: f64,
    height: f64,
}

struct LayoutEdge {
    edge: ReportEdge,
    source_idx: usize,
    target_idx: usize,
    start_port: Port,
    end_port: Port,
}

fn declared_ports(flows: &[ReportFlow], side: Side) -> Vec<Port> {
    flows
        .iter()
        .enumerate()
        .map(|(row, flow)| match flow {
            ReportFlow::Exchange(ex) => Port {
                side,
                row,
                label: ex.label.clone(),
                id: Some(ex.id.clone()),
            },
            ReportFlow::Text(txt) => Port {
                side,
                row,
                label: txt.clone(),
                id: None,
            },
        })
        .collect()
}

fn connection_port(
    node: &mut LayoutNode,
    ex_id: Option<&str>,
    side: Side,
    label: &ReportText,
) -> Port {
    if let Some(id) = ex_id {
        return node
            .left_ports
            .iter()
            .chain(node.right_ports.iter())
            .find(|p| p.id.as_deref() == Some(id))
            .unwrap()
            .clone();
    }
    let list = match side {
        Side::Left => &mut node.left_ports,
        Side::Right => &mut node.right_ports,
    };
    let port = Port {
        side,
        row: list.len(),
        label: label.clone(),
        id: None,
    };
    list.push(port.clone());
    port
}

fn port_position(node: &LayoutNode, port: &Port) -> Point {
    Point {
        x: node.x
            + if port.side == Side::Left {
                0.0
            } else {
                NODE_WIDTH
            },
        y: node.y + FIRST_PORT_Y + (port.row as f64) * PORT_STEP,
    }
}

fn js_sign(v: f64) -> f64 {
    if v > 0.0 {
        1.0
    } else if v < 0.0 {
        -1.0
    } else {
        0.0
    }
}

fn corner_path(points: &[Point]) -> String {
    let mut parts = vec![format!(
        "M {} {}",
        num_str(points[0].x),
        num_str(points[0].y)
    )];
    let offset = |vertex: Point, neighbor: Point| {
        let dx = neighbor.x - vertex.x;
        let dy = neighbor.y - vertex.y;
        let radius = 4.0_f64.min((dx.abs() + dy.abs()) / 2.0);
        format!(
            "{} {}",
            num_str(vertex.x + js_sign(dx) * radius),
            num_str(vertex.y + js_sign(dy) * radius)
        )
    };
    for idx in 1..points.len() - 1 {
        let v = points[idx];
        parts.push(format!(
            "L {} Q {} {} {}",
            offset(v, points[idx - 1]),
            num_str(v.x),
            num_str(v.y),
            offset(v, points[idx + 1])
        ));
    }
    let last = *points.last().unwrap();
    format!(
        "{} L {} {}",
        parts.join(" "),
        num_str(last.x),
        num_str(last.y)
    )
}

fn render_exchange_table(
    heading: &str,
    flows: &[&ReportFlow],
    connected: &BTreeMap<String, Vec<&ReportEdge>>,
    references: bool,
) -> String {
    if flows.is_empty() {
        return String::new();
    }
    let mut rows = String::new();
    for flow in flows {
        match flow {
            ReportFlow::Text(txt) => {
                rows.push_str(&format!(
                    "<tr><td colspan=\"3\">{}</td></tr>",
                    render_localized(txt)
                ));
            }
            ReportFlow::Exchange(ex) => {
                let edges = connected.get(&ex.id).map(Vec::as_slice).unwrap_or(&[]);
                let mut label = render_localized(&ex.label);
                if edges.len() == 1 {
                    label = format!(
                        "<a class=\"exchange-link\" href=\"#edge-{}\">{label}</a>",
                        edges[0].id
                    );
                } else if edges.len() > 1 {
                    let items: String = edges
                        .iter()
                        .map(|e| {
                            format!(
                                "<li><a class=\"exchange-link\" href=\"#edge-{}\">{}</a></li>",
                                e.id,
                                render_localized(&e.label)
                            )
                        })
                        .collect();
                    label.push_str(&format!("<ul class=\"exchange-links\">{items}</ul>"));
                }
                let note_html = match &ex.note {
                    Some(n) => format!("<small>{}</small>", render_localized(n)),
                    None => String::new(),
                };
                rows.push_str(&format!(
                    "<tr data-exchange-id=\"{}\"><th scope=\"row\">{label}{note_html}</th><td class=\"exchange-amount\">{}</td><td class=\"exchange-unit\">{}</td></tr>",
                    ex.id,
                    escape_html(&num_str(ex.amount)),
                    escape_html(&ex.unit)
                ));
            }
        }
    }
    let cls = if references {
        "exchange-table reference-table"
    } else {
        "exchange-table"
    };
    format!(
        "<table class=\"{cls}\"><caption>{heading}</caption><thead><tr><th scope=\"col\">{}</th><th scope=\"col\">{}</th><th scope=\"col\">{}</th></tr></thead><tbody>{rows}</tbody></table>",
        ui("Flow", "流名称"),
        ui("Amount", "用量"),
        ui("Unit", "单位")
    )
}

fn render_process_detail(
    node: &ReportNode,
    incoming: &[&ReportEdge],
    outgoing: &[&ReportEdge],
    cite: &dyn Fn(&[String]) -> String,
) -> String {
    let mut connections: BTreeMap<String, Vec<&ReportEdge>> = BTreeMap::new();
    for edge in incoming {
        if let Some((_, ref to_ex)) = edge.exchanges {
            connections.entry(to_ex.clone()).or_default().push(edge);
        }
    }
    for edge in outgoing {
        if let Some((ref from_ex, _)) = edge.exchanges {
            let entry = connections.entry(from_ex.clone()).or_default();
            if !entry.iter().any(|e| e.id == edge.id) {
                entry.push(edge);
            }
        }
    }
    let is_ref = |f: &&ReportFlow| matches!(f, ReportFlow::Exchange(e) if e.reference);
    let inputs: Vec<&ReportFlow> = node.inputs.iter().filter(|f| !is_ref(f)).collect();
    let outputs: Vec<&ReportFlow> = node.outputs.iter().filter(|f| !is_ref(f)).collect();
    let ref_in: Vec<&ReportFlow> = node.inputs.iter().filter(is_ref).collect();
    let ref_out: Vec<&ReportFlow> = node.outputs.iter().filter(is_ref).collect();
    let kind_label = if node.kind == "background" {
        ui("Background process", "背景过程")
    } else {
        ui("Foreground process", "前景过程")
    };
    let details_html = match &node.details {
        Some(d) => format!("<p>{}</p>", render_localized(d)),
        None => String::new(),
    };
    format!(
        "<article class=\"detail process-detail\" id=\"node-{}\" tabindex=\"-1\"><header class=\"process-header\"><div class=\"detail-kicker\">{kind_label}</div><h3>{}</h3>{details_html}</header>{}{}{}{}{}</article>",
        node.id,
        render_localized(&node.label),
        render_exchange_table(
            &ui("Reference input", "参考输入"),
            &ref_in,
            &connections,
            true
        ),
        render_exchange_table(
            &ui("Reference output", "参考输出"),
            &ref_out,
            &connections,
            true
        ),
        render_exchange_table(&ui("Inputs", "输入流"), &inputs, &connections, false),
        render_exchange_table(&ui("Outputs", "输出流"), &outputs, &connections, false),
        cite(&node.sources),
    )
}

fn render_connection_detail(edge: &ReportEdge, source: &ReportNode, target: &ReportNode) -> String {
    let endpoints = format!(
        "<a href=\"#node-{}\">{}</a><span aria-hidden=\"true\"> → </span><a href=\"#node-{}\">{}</a>",
        source.id,
        render_localized(&source.label),
        target.id,
        render_localized(&target.label)
    );
    let amount = if edge.amount.is_none() && edge.unit.is_none() {
        String::new()
    } else {
        let amt = match edge.amount {
            Some(a) => escape_html(&num_str(a)),
            None => escape_html("—"),
        };
        let unit = escape_html(edge.unit.as_deref().unwrap_or(""));
        format!("<p class=\"connection-amount\">{amt} {unit}</p>")
    };
    let metadata = match &edge.exchanges {
        Some((from_ex, to_ex)) => format!(
            " data-from-node=\"{}\" data-to-node=\"{}\" data-from-exchange=\"{from_ex}\" data-to-exchange=\"{to_ex}\"",
            source.id, target.id
        ),
        None => String::new(),
    };
    let details = match &edge.details {
        Some(d) => format!("<p>{}</p>", render_localized(d)),
        None => String::new(),
    };
    format!(
        "<article class=\"detail connection\" id=\"edge-{}\" tabindex=\"-1\"{metadata}><h3>{}</h3><div class=\"connection-route\">{endpoints}</div>{amount}{details}</article>",
        edge.id,
        render_localized(&edge.label)
    )
}

fn render_graph(model: &ReportModel, cite: &dyn Fn(&[String]) -> String) -> String {
    let mut node_index: BTreeMap<String, usize> = BTreeMap::new();
    let mut nodes: Vec<LayoutNode> = model
        .nodes
        .iter()
        .enumerate()
        .map(|(idx, n)| {
            node_index.insert(n.id.clone(), idx);
            LayoutNode {
                node: n.clone(),
                left_ports: declared_ports(&n.inputs, Side::Left),
                right_ports: declared_ports(&n.outputs, Side::Right),
                incoming: Vec::new(),
                outgoing: Vec::new(),
                depth: 0,
                x: 0.0,
                y: 0.0,
                height: 0.0,
            }
        })
        .collect();

    let mut edges: Vec<LayoutEdge> = Vec::with_capacity(model.edges.len());
    for (eidx, e) in model.edges.iter().enumerate() {
        let sidx = node_index[&e.from];
        let tidx = node_index[&e.to];
        let start_port = connection_port(
            &mut nodes[sidx],
            e.exchanges.as_ref().map(|(f, _)| f.as_str()),
            Side::Right,
            &e.label,
        );
        let end_port = connection_port(
            &mut nodes[tidx],
            e.exchanges.as_ref().map(|(_, t)| t.as_str()),
            Side::Left,
            &e.label,
        );
        nodes[sidx].outgoing.push(eidx);
        nodes[tidx].incoming.push(eidx);
        edges.push(LayoutEdge {
            edge: e.clone(),
            source_idx: sidx,
            target_idx: tidx,
            start_port,
            end_port,
        });
    }

    let mut pending: Vec<bool> = vec![true; nodes.len()];
    let mut pending_count = nodes.len();
    let mut indegree: Vec<usize> = nodes
        .iter()
        .enumerate()
        .map(|(i, n)| {
            n.incoming
                .iter()
                .filter(|&&eidx| edges[eidx].source_idx != i)
                .count()
        })
        .collect();
    let mut queue: Vec<usize> = (0..nodes.len()).filter(|&i| indegree[i] == 0).collect();
    let mut cursor = 0usize;
    let mut columns: Vec<Vec<usize>> = Vec::new();
    while pending_count > 0 {
        let nidx = if cursor < queue.len() {
            let v = queue[cursor];
            cursor += 1;
            v
        } else {
            pending.iter().position(|&p| p).unwrap()
        };
        pending[nidx] = false;
        pending_count -= 1;
        let depth = nodes[nidx].depth;
        while columns.len() <= depth {
            columns.push(Vec::new());
        }
        columns[depth].push(nidx);
        let outgoing = nodes[nidx].outgoing.clone();
        for eidx in outgoing {
            let tidx = edges[eidx].target_idx;
            if !pending[tidx] {
                continue;
            }
            if depth + 1 > nodes[tidx].depth {
                nodes[tidx].depth = depth + 1;
            }
            indegree[tidx] -= 1;
            if indegree[tidx] == 0 {
                queue.push(tidx);
            }
        }
    }

    for n in &mut nodes {
        let port_rows = n.left_ports.len().max(n.right_ports.len()) as f64;
        n.height = 120.0_f64.max(FIRST_PORT_Y + 4.0 + PORT_STEP * port_rows);
    }

    let mut lanes: BTreeMap<usize, f64> = BTreeMap::new();
    let mut routed_count = 0usize;
    for (eidx, e) in edges.iter().enumerate() {
        let is_routed = nodes[e.target_idx].depth != nodes[e.source_idx].depth + 1
            || e.start_port.side != Side::Right
            || e.end_port.side != Side::Left;
        if is_routed {
            lanes.insert(eidx, MARGIN + (routed_count as f64) * 14.0);
            routed_count += 1;
        }
    }
    let top = MARGIN + (routed_count as f64) * 14.0;
    let col_heights: Vec<f64> = columns
        .iter()
        .map(|col| {
            let sum: f64 = col.iter().map(|&idx| nodes[idx].height).sum();
            sum + ROW_GAP * ((col.len() - 1) as f64)
        })
        .collect();
    let body_height = col_heights.iter().copied().fold(158.0_f64, f64::max);
    for (col_idx, col) in columns.iter().enumerate() {
        let mut y = top + (body_height - col_heights[col_idx]) / 2.0;
        for &nidx in col {
            nodes[nidx].x = MARGIN + (col_idx as f64) * (NODE_WIDTH + COLUMN_GAP);
            nodes[nidx].y = y;
            y += nodes[nidx].height + ROW_GAP;
        }
    }

    let mut forward_by_col: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for (eidx, e) in edges.iter().enumerate() {
        if lanes.contains_key(&eidx) {
            continue;
        }
        forward_by_col
            .entry(nodes[e.source_idx].depth)
            .or_default()
            .push(eidx);
    }
    let mut tracks: BTreeMap<usize, f64> = BTreeMap::new();
    for mut group in forward_by_col.into_values() {
        let track_order = |eidx: usize| -> f64 {
            let e = &edges[eidx];
            let sy = port_position(&nodes[e.source_idx], &e.start_port).y;
            let ey = port_position(&nodes[e.target_idx], &e.end_port).y;
            if sy < ey { -ey } else { ey }
        };
        group.sort_by(|&a, &b| track_order(a).total_cmp(&track_order(b)));
        let glen = group.len() as f64;
        let inset = 32.0;
        let spacing = (COLUMN_GAP - 2.0 * inset) / (glen + 1.0);
        for (idx, eidx) in group.into_iter().enumerate() {
            let sx = nodes[edges[eidx].source_idx].x;
            tracks.insert(eidx, sx + NODE_WIDTH + inset + ((idx + 1) as f64) * spacing);
        }
    }

    let width = 2.0 * MARGIN
        + (columns.len() as f64) * NODE_WIDTH
        + ((columns.len() - 1) as f64) * COLUMN_GAP;
    let height = top + body_height + MARGIN;

    let fo = |x: f64, y: f64, w: f64, h: f64, cls: &str, content: &str| {
        format!(
            "<foreignObject x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\"><div xmlns=\"http://www.w3.org/1999/xhtml\" class=\"{cls}\">{content}</div></foreignObject>",
            num_str(x),
            num_str(y),
            num_str(w),
            num_str(h)
        )
    };

    let mut links_html = String::new();
    for (eidx, e) in edges.iter().enumerate() {
        let start = port_position(&nodes[e.source_idx], &e.start_port);
        let end = port_position(&nodes[e.target_idx], &e.end_port);
        let lane = lanes.get(&eidx).copied();
        let start_bend = start.x
            + if e.start_port.side == Side::Right {
                18.0
            } else {
                -18.0
            };
        let end_dir = if e.end_port.side == Side::Right {
            1.0
        } else {
            -1.0
        };
        let end_bend = end.x
            + end_dir
                * if end.x + end_dir * 18.0 == start_bend {
                    28.0
                } else {
                    18.0
                };
        let (route, label_x, label_y) = match lane {
            None => {
                let mid = tracks[&eidx];
                (
                    vec![
                        start,
                        Point { x: mid, y: start.y },
                        Point { x: mid, y: end.y },
                        end,
                    ],
                    mid,
                    (start.y + end.y) / 2.0,
                )
            }
            Some(l) => (
                vec![
                    start,
                    Point {
                        x: start_bend,
                        y: start.y,
                    },
                    Point {
                        x: start_bend,
                        y: l,
                    },
                    Point { x: end_bend, y: l },
                    Point {
                        x: end_bend,
                        y: end.y,
                    },
                    end,
                ],
                (start_bend + end_bend) / 2.0,
                l,
            ),
        };
        let d = corner_path(&route);
        let name = render_localized(&e.edge.label);
        links_html.push_str(&format!(
            "<a class=\"network-edge\" href=\"#edge-{}\" data-graph-link=\"edge-{}\"><path class=\"edge-hit\" d=\"{d}\"/><path class=\"edge-path\" d=\"{d}\" marker-end=\"url(#network-arrow)\"/>{}</a>",
            e.edge.id,
            e.edge.id,
            fo(
                label_x - 4.0,
                label_y - 4.0,
                8.0,
                8.0,
                "network-edge-label",
                &format!("<span class=\"network-visually-hidden\">{name}</span>")
            )
        ));
    }

    let mut cards_html = String::new();
    for n in &nodes {
        let x = n.x;
        let y = n.y;
        let size = n.height;
        let id = &n.node.id;
        let label = render_localized(&n.node.label);
        let reference = if model.reference_node_id.as_deref() == Some(id.as_str()) {
            fo(
                x,
                y - 23.0,
                90.0,
                22.0,
                "network-reference",
                &format!(
                    "<span aria-hidden=\"true\">★</span><span class=\"network-visually-hidden\">{}</span>",
                    ui("Reference process", "基准过程")
                ),
            )
        } else {
            String::new()
        };
        let directions = fo(
            x,
            y + 31.0,
            NODE_WIDTH,
            22.0,
            "network-node-directions",
            &format!(
                "<span>{}</span><span>{}</span>",
                ui("Input", "流入"),
                ui("Output", "流出")
            ),
        );
        let mut ports_html = String::new();
        for port in n.left_ports.iter().chain(n.right_ports.iter()) {
            let pos = port_position(n, port);
            let label_x = if port.side == Side::Left {
                x + 12.0
            } else {
                x + NODE_WIDTH / 2.0
            };
            let side_str = if port.side == Side::Left {
                "left"
            } else {
                "right"
            };
            ports_html.push_str(&format!(
                "<rect class=\"node-port\" x=\"{}\" y=\"{}\" width=\"8\" height=\"8\"/>{}",
                num_str(pos.x - 4.0),
                num_str(pos.y - 4.0),
                fo(
                    label_x,
                    pos.y - 9.0,
                    NODE_WIDTH / 2.0 - 12.0,
                    18.0,
                    &format!("network-port-label {side_str}"),
                    &render_localized(&port.label)
                )
            ));
        }
        let title = format!(
            "<path class=\"node-header\" d=\"M {} {} V {} Q {} {} {} {} H {} Q {} {} {} {} V {} Z\"/>{}",
            num_str(x),
            num_str(y + 26.0),
            num_str(y + 5.0),
            num_str(x),
            num_str(y),
            num_str(x + 5.0),
            num_str(y),
            num_str(x + NODE_WIDTH - 5.0),
            num_str(x + NODE_WIDTH),
            num_str(y),
            num_str(x + NODE_WIDTH),
            num_str(y + 5.0),
            num_str(y + 26.0),
            fo(
                x + 6.0,
                y,
                NODE_WIDTH - 12.0,
                26.0,
                "network-node-title",
                &label
            )
        );
        cards_html.push_str(&format!(
            "<a class=\"graph-node network-node\" data-process-kind=\"{}\" href=\"#node-{id}\" data-graph-link=\"node-{id}\"><rect class=\"node-body\" x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\" rx=\"5\"/>{title}{directions}{ports_html}{reference}</a>",
            n.node.kind,
            num_str(x),
            num_str(y),
            num_str(NODE_WIDTH),
            num_str(size)
        ));
    }

    let panel = format!(
        "<div class=\"model-panel network-panel\"><span class=\"network-title network-visually-hidden\">{}</span><div class=\"network-workspace\"><div class=\"network-canvas\"><div class=\"network-controls\" hidden><button type=\"button\" data-zoom=\"out\" data-label-en=\"Zoom out\" data-label-zh=\"缩小\">−</button><output class=\"network-zoom\">100%</output><button type=\"button\" data-zoom=\"in\" data-label-en=\"Zoom in\" data-label-zh=\"放大\">+</button><button type=\"button\" data-zoom=\"fit\">{}</button><button type=\"button\" class=\"network-expand\"><span class=\"network-open\">{}</span><span class=\"network-close\" hidden>{}</span></button></div><div class=\"graph-scroll network-viewport\" tabindex=\"0\" data-label-en=\"Process graph\" data-label-zh=\"过程图\"><svg id=\"model-svg\" class=\"network-svg\" role=\"group\" viewBox=\"0 0 {} {}\" width=\"{}\" height=\"{}\"><defs><marker id=\"network-arrow\" viewBox=\"0 0 10 10\" refX=\"9\" refY=\"5\" markerWidth=\"7\" markerHeight=\"7\" markerUnits=\"userSpaceOnUse\" orient=\"auto\"><path d=\"M 0 0 L 10 5 L 0 10 z\" class=\"network-arrow\"/></marker></defs>{links_html}{cards_html}</svg></div></div><aside class=\"network-inspector\" hidden data-label-en=\"Selected model details\" data-label-zh=\"所选模型详情\"></aside></div><p class=\"legend network-legend\">{}</p></div>",
        ui("Process network", "过程网络"),
        ui("Fit", "适应画布"),
        ui("Full screen", "全屏"),
        ui("Exit full screen", "退出全屏"),
        num_str(width),
        num_str(height),
        num_str(width),
        num_str(height),
        ui(
            "Select a process or connection. Drag to pan.",
            "点击过程或连线查看，拖动画布可平移。"
        )
    );

    let mut processes_html = String::new();
    for n in &nodes {
        let inc: Vec<&ReportEdge> = n.incoming.iter().map(|&ei| &edges[ei].edge).collect();
        let out: Vec<&ReportEdge> = n.outgoing.iter().map(|&ei| &edges[ei].edge).collect();
        processes_html.push_str(&render_process_detail(&n.node, &inc, &out, cite));
    }
    let mut connections_html = String::new();
    for e in &edges {
        connections_html.push_str(&render_connection_detail(
            &e.edge,
            &nodes[e.source_idx].node,
            &nodes[e.target_idx].node,
        ));
    }
    let first_id = model
        .reference_node_id
        .as_deref()
        .or_else(|| {
            nodes
                .iter()
                .find(|n| n.node.kind == "foreground")
                .map(|n| n.node.id.as_str())
        })
        .unwrap_or_else(|| nodes[0].node.id.as_str());

    format!(
        "{panel}<div class=\"process-catalog\" data-default-process=\"node-{first_id}\"><button type=\"button\" class=\"catalog-toggle\" aria-controls=\"process-catalog-content\" aria-expanded=\"true\" hidden><span class=\"catalog-open-label\">{}</span><span class=\"catalog-close-label\">{}</span></button><div id=\"process-catalog-content\" class=\"catalog-content\"><h3 class=\"catalog-heading\">{}</h3>{processes_html}{connections_html}</div></div>",
        ui("View complete process inventory", "查看完整过程清单"),
        ui("Hide complete process inventory", "收起完整过程清单"),
        ui("Process inventory", "完整过程清单"),
    )
}

// --- Full HTML rendering ---

fn render_table(columns: &[ReportText], rows: &[Vec<ReportCell>]) -> String {
    let controls = if rows.len() > 10 {
        format!(
            "<div class=\"table-controls\"><label>{}<input type=\"search\" data-label-en=\"Filter rows\" data-label-zh=\"筛选表格\"></label><span role=\"status\">{} / {}</span></div>",
            ui("Filter rows", "筛选表格"),
            rows.len(),
            rows.len()
        )
    } else {
        String::new()
    };
    let headings: String = columns
        .iter()
        .map(|c| format!("<th scope=\"col\">{}</th>", render_localized(c)))
        .collect();
    let mut body = String::new();
    for row in rows {
        body.push_str("<tr>");
        for cell in row {
            match cell {
                ReportCell::Number(n) => {
                    body.push_str(&format!(
                        "<td class=\"numeric\">{}</td>",
                        escape_html(&num_str(*n))
                    ));
                }
                ReportCell::Text(t) => {
                    body.push_str(&format!("<td>{}</td>", render_localized(t)));
                }
            }
        }
        body.push_str("</tr>");
    }
    let dt_attr = if controls.is_empty() {
        ""
    } else {
        " data-table"
    };
    format!(
        "<div class=\"table-wrap\"{dt_attr}>{controls}<table><thead><tr>{headings}</tr></thead><tbody>{body}</tbody></table></div>"
    )
}

fn render_results_overview(report: &ResearchReport) -> String {
    let single = report.results.len() == 1;
    let overview: Vec<&ReportResultItem> = report
        .results
        .iter()
        .filter(|it| it.summary.unwrap_or(single))
        .collect();
    if overview.is_empty() {
        return String::new();
    }
    let mut tiles = String::new();
    for it in overview {
        let ctx_html = match &it.context {
            Some(c) => format!(
                "<div class=\"result-context\">{}</div>",
                render_localized(c)
            ),
            None => String::new(),
        };
        let val_s = num_str(it.value);
        let fmt_s = format_sig_digits(it.value, 4, true);
        tiles.push_str(&format!(
            "<article class=\"result-tile\"><div class=\"result-label\">{}</div>{ctx_html}<div class=\"result-number\"><data value=\"{val_s}\" title=\"{val_s}\">{}</data> <span>{}</span></div></article>",
            render_localized(&it.label),
            escape_html(&fmt_s),
            escape_html(&it.unit)
        ));
    }
    format!(
        "<section class=\"result-summary\" data-label-en=\"Key results\" data-label-zh=\"主要结果\">{tiles}</section>"
    )
}

fn load_brand_assets(package_root: Option<&Path>) -> Result<(String, String), AppError> {
    let Some(root) = package_root else {
        return Err(AppError::cli(
            "REPORT_RENDER_FAILED",
            "Could not locate package assets/report directory.",
            1,
        ));
    };
    let read_data_uri = |name: &str, mime: &str| -> Result<String, AppError> {
        let bytes = fs::read(root.join("assets").join("report").join(name)).map_err(|_| {
            AppError::cli(
                "REPORT_RENDER_FAILED",
                format!("Could not read report brand asset: {name}"),
                1,
            )
        })?;
        Ok(format!(
            "data:{mime};base64,{}",
            base64_standard_encode(&bytes)
        ))
    };
    let logo = read_data_uri("tiangong-lca-logo.svg", "image/svg+xml")?;
    let cover = read_data_uri("lifecycle-cover.webp", "image/webp")?;
    Ok((logo, cover))
}

fn render_research_report(
    report: &ResearchReport,
    package_root: Option<&Path>,
) -> Result<String, AppError> {
    let source_numbers: BTreeMap<&str, usize> = report
        .sources
        .iter()
        .enumerate()
        .map(|(idx, s)| (s.id.as_str(), idx + 1))
        .collect();
    let cite = |ids: &[String]| -> String {
        if ids.is_empty() {
            return String::new();
        }
        let mut seen = BTreeSet::new();
        let mut links = Vec::new();
        for id in ids {
            if seen.insert(id.as_str()) {
                let num = source_numbers[id.as_str()];
                links.push(format!(
                    "<a href=\"#source-{id}\"><span aria-hidden=\"true\">[</span>{num}<span aria-hidden=\"true\">]</span></a>"
                ));
            }
        }
        format!(
            "<p class=\"source-refs\">{} {}</p>",
            ui("Sources", "资料来源"),
            links.join(" ")
        )
    };

    let mut sections: Vec<(String, ReportText, String)> = Vec::new();
    for (i, s) in report.sections.iter().enumerate() {
        let mut html = String::new();
        if let Some(ref b) = s.body {
            html.push_str(&format!("<p class=\"prose\">{}</p>", render_localized(b)));
        }
        if let Some(ref tbl) = s.table {
            html.push_str(&render_table(&tbl.columns, &tbl.rows));
        }
        html.push_str(&cite(&s.sources));
        sections.push((format!("section-{}", i + 1), s.title.clone(), html));
    }
    if let Some(ref model) = report.model {
        sections.push((
            "model".to_string(),
            ReportText::Bilingual(vec![
                ("en".to_string(), "Model structure".to_string()),
                ("zh".to_string(), "模型结构".to_string()),
            ]),
            render_graph(model, &cite),
        ));
    }
    if !report.results.is_empty() {
        let has_context = report.results.iter().any(|r| r.context.is_some());
        let has_method = report.results.iter().any(|r| r.method.is_some());
        let mut cols = vec![
            ReportText::Bilingual(vec![
                ("en".to_string(), "Indicator".to_string()),
                ("zh".to_string(), "指标".to_string()),
            ]),
            ReportText::Bilingual(vec![
                ("en".to_string(), "Value".to_string()),
                ("zh".to_string(), "数值".to_string()),
            ]),
            ReportText::Bilingual(vec![
                ("en".to_string(), "Unit".to_string()),
                ("zh".to_string(), "单位".to_string()),
            ]),
        ];
        if has_context {
            cols.push(ReportText::Bilingual(vec![
                ("en".to_string(), "Basis".to_string()),
                ("zh".to_string(), "核算口径".to_string()),
            ]));
        }
        if has_method {
            cols.push(ReportText::Bilingual(vec![
                ("en".to_string(), "Assessment method".to_string()),
                ("zh".to_string(), "评价方法".to_string()),
            ]));
        }
        let mut rows = Vec::with_capacity(report.results.len());
        for r in &report.results {
            let mut row = vec![
                ReportCell::Text(r.label.clone()),
                ReportCell::Number(r.value),
                ReportCell::Text(ReportText::Plain(r.unit.clone())),
            ];
            if has_context {
                row.push(ReportCell::Text(
                    r.context
                        .clone()
                        .unwrap_or_else(|| ReportText::Plain("—".to_string())),
                ));
            }
            if has_method {
                row.push(ReportCell::Text(
                    r.method
                        .clone()
                        .unwrap_or_else(|| ReportText::Plain("—".to_string())),
                ));
            }
            rows.push(row);
        }
        sections.push((
            "results".to_string(),
            ReportText::Bilingual(vec![
                ("en".to_string(), "Calculation results".to_string()),
                ("zh".to_string(), "计算结果".to_string()),
            ]),
            render_table(&cols, &rows),
        ));
    }
    if let Some(ref analysis) = report.analysis {
        for (i, block) in analysis.contributions.iter().enumerate() {
            let html = format!("{}{}", render_contributions(block), cite(&block.sources));
            sections.push((format!("contribution-{}", i + 1), block.title.clone(), html));
        }
        for (i, block) in analysis.sensitivity.iter().enumerate() {
            let html = format!("{}{}", render_sensitivity(block), cite(&block.sources));
            sections.push((format!("sensitivity-{}", i + 1), block.title.clone(), html));
        }
    }
    if let Some(ref interp) = report.interpretation {
        sections.push((
            "interpretation".to_string(),
            ReportText::Bilingual(vec![
                ("en".to_string(), "Results interpretation".to_string()),
                ("zh".to_string(), "结果解读".to_string()),
            ]),
            format!(
                "<p class=\"prose\">{}</p>{}",
                render_localized(&interp.body),
                cite(&interp.sources)
            ),
        ));
    }
    if !report.limitations.is_empty() {
        let items: String = report
            .limitations
            .iter()
            .map(|v| format!("<li>{}</li>", render_localized(v)))
            .collect();
        sections.push((
            "limitations".to_string(),
            ReportText::Bilingual(vec![
                ("en".to_string(), "Study limitations".to_string()),
                ("zh".to_string(), "研究局限".to_string()),
            ]),
            format!("<ul class=\"limitations\">{items}</ul>"),
        ));
    }
    if !report.sources.is_empty() {
        let items: String = report
            .sources
            .iter()
            .map(|s| {
                let note = match &s.note {
                    Some(n) => format!("<p>{}</p>", render_localized(n)),
                    None => String::new(),
                };
                let url = match &s.url {
                    Some(u) => {
                        let eu = escape_html(u);
                        format!(
                            "<a class=\"source-url\" href=\"{eu}\" target=\"_blank\" rel=\"noopener noreferrer\">{eu}</a>"
                        )
                    }
                    None => String::new(),
                };
                format!(
                    "<li id=\"source-{}\"><strong>{}</strong>{note}{url}</li>",
                    s.id,
                    render_localized(&s.title)
                )
            })
            .collect();
        sections.push((
            "sources".to_string(),
            ReportText::Bilingual(vec![
                ("en".to_string(), "Sources and evidence".to_string()),
                ("zh".to_string(), "来源与依据".to_string()),
            ]),
            format!("<ol class=\"sources\">{items}</ol>"),
        ));
    }

    let script_hash = base64_standard_encode(&Sha256::digest(REPORT_BROWSER.as_bytes()));
    let (logo, cover) = load_brand_assets(package_root)?;
    let title_plain = match &report.title {
        ReportText::Plain(s) => s.as_str(),
        ReportText::Bilingual(entries) => entries
            .iter()
            .find(|(k, _)| k == &report.language)
            .map(|(_, v)| v.as_str())
            .unwrap_or_else(|| entries[0].1.as_str()),
    };
    let lang = &report.language;
    let lang_opts = [("zh", "中文"), ("en", "English")]
        .iter()
        .map(|(v, l)| {
            let sel = if lang == v { " selected" } else { "" };
            format!("<option value=\"{v}\"{sel}>{l}</option>")
        })
        .collect::<String>();
    let subtitle_html = match &report.subtitle {
        Some(sub) => format!("<p class=\"subtitle\">{}</p>", render_localized(sub)),
        None => String::new(),
    };
    let layout_html = if sections.is_empty() {
        String::new()
    } else {
        let toc_links: String = sections
            .iter()
            .enumerate()
            .map(|(i, (sid, stitle, _))| {
                format!(
                    "<a href=\"#{sid}\">{:02} · {}</a>",
                    i + 1,
                    render_localized(stitle)
                )
            })
            .collect();
        let main_secs: String = sections
            .iter()
            .map(|(sid, stitle, shtml)| {
                format!(
                    "<section id=\"{sid}\" class=\"section\"><h2>{}</h2>{shtml}</section>",
                    render_localized(stitle)
                )
            })
            .collect();
        format!(
            "<div class=\"layout\"><nav class=\"toc\" data-label-en=\"Contents\" data-label-zh=\"目录\"><div class=\"toc-title\">{}</div>{toc_links}</nav><main>{main_secs}</main></div>",
            ui("CONTENTS", "报告目录")
        )
    };

    Ok(format!(
        "<!doctype html>\n<html lang=\"{lang}\" data-language=\"{lang}\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; img-src data:; script-src 'sha256-{script_hash}'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'; connect-src 'none'\"><title>{}</title><style>{REPORT_CSS}</style></head><body>\n<div class=\"toolbar\"><span class=\"brand\"><img class=\"official-logo\" src=\"{logo}\" alt=\"\">TIANGONG LCA <span class=\"brand-divider\">/</span> {}</span><label for=\"report-language\">{}</label><select id=\"report-language\">{lang_opts}</select><button id=\"report-print\" class=\"primary-button\">{}</button></div>\n<header class=\"hero\" style=\"--cover-art:url('{cover}')\"><div class=\"cover-copy\"><div class=\"eyebrow\">{}</div><h1>{}</h1>{subtitle_html}</div></header><div class=\"page\">{}{layout_html}</div><script>{REPORT_BROWSER}</script></body></html>\n",
        escape_html(title_plain),
        ui("Research report", "研究报告"),
        ui("Language", "语言"),
        ui("Print / Save as PDF", "打印 / 导出 PDF"),
        ui("LIFE CYCLE ASSESSMENT", "生命周期评价"),
        render_localized(&report.title),
        render_results_overview(report),
    ))
}

fn write_research_report(
    report: &ResearchReport,
    output: &str,
    force: bool,
    input: &str,
    cwd: &Path,
    package_root: Option<&Path>,
) -> Result<ArtifactRecord, AppError> {
    assert_separate_command_files(cwd, output, Some(input))?;
    let destination = resolve_path(cwd, output);
    let html = render_research_report(report, package_root)?;
    static SEQ: AtomicU64 = AtomicU64::new(1);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let temp = PathBuf::from(format!(
        "{}.{}.{seq}.tmp",
        destination.display(),
        std::process::id()
    ));
    let res: std::io::Result<()> = (|| {
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        opts.open(&temp)
            .and_then(|mut f| f.write_all(html.as_bytes()).and_then(|()| f.sync_all()))?;
        if force {
            fs::rename(&temp, &destination)
        } else {
            fs::hard_link(&temp, &destination)
        }
    })();
    let _ = fs::remove_file(&temp);
    res.map_err(|_| {
        AppError::input_cat(
            "REPORT_OUTPUT_UNAVAILABLE",
            "Choose a writable new HTML path, or use --force to replace a separate report.",
            CommandErrorCategory::Environment,
        )
    })?;
    Ok(ArtifactRecord {
        path: destination.to_string_lossy().into_owned(),
        purpose: "interactive_report_html".to_string(),
        bytes: html.len(),
    })
}

fn render_report_help(json_flag: bool) -> CliResult {
    let help = json!({
        "command": "report render",
        "purpose": "Render supplied research content as one offline interactive HTML report. No research, translation, calculation, remote reads or publication.",
        "options": ["--input <report.json|->", "--output <report.html>", "--force", "--json"],
        "input": {
            "title": "text or {en,zh}",
            "subtitle": "optional text or {en,zh}",
            "language": "en | zh (default)",
            "sections": "[{title,body?,sources?,table?:{columns,rows}}]",
            "sources": "[{id,title,url?,note?}]",
            "model": "{referenceNodeId?,nodes:[{id,label,kind?,details?,inputs?,outputs?,sources?}],edges:[{id,from,to,label,amount?,unit?,details?,exchanges?:{from,to}}]}",
            "results": "[{label,value,unit,method?,context?,summary?:boolean}]",
            "analysis": {
                "contributions": "[{title,unit,total?,items:[{label,value,nodeId?}],sources?}]",
                "sensitivity": "[{title,unit,baseline,scenarios:[{label,value,description?}],sources?}]"
            },
            "interpretation": "{body,sources?} (displayed after results and analysis)",
            "limitations": "[text]"
        },
        "modelExchange": "Each inputs/outputs item is text or {id,label,amount,unit,reference?:boolean,note?}. Edge exchanges.from/to identify the exact exchanges in the source/target nodes.",
        "defaults": "Only title is required. Text is escaped plain text. A single result appears in the overview unless summary is false; with multiple results, mark summary:true on the principal results. Analysis is optional and displays supplied values only.",
        "output": "Self-contained branded HTML with Chinese/English switching, an interactive model viewer, optional analysis charts, filtered tables, and a print layout. Print / Save as PDF uses the reader’s browser.",
        "example": "tiangong-lca report render --input report.json --output report.html --json",
        "exampleInput": {
            "title": { "en": "Product study", "zh": "产品研究" },
            "sections": [
                {
                    "title": { "en": "Goal and scope", "zh": "目标与范围" },
                    "body": {
                        "en": "One product; assumptions remain explicit.",
                        "zh": "一个产品；明确说明假设。"
                    }
                }
            ]
        }
    });
    CliResult {
        exit_code: 0,
        stdout: if json_flag {
            format!("{}\n", serde_json::to_string(&help).unwrap())
        } else {
            format!(
                "{}\n\n{}\n{}\nUse --help --json for the input shape and example.\n",
                help["example"].as_str().unwrap(),
                help["purpose"].as_str().unwrap(),
                help["output"].as_str().unwrap(),
            )
        },
        stderr: String::new(),
    }
}

struct ReportFlags {
    help: bool,
    force: bool,
    input: Option<String>,
    output: Option<String>,
}

fn parse_report_flags(args: &[String]) -> Result<ReportFlags, AppError> {
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    let mut help = false;
    let mut force = false;
    let mut input = None;
    let mut output = None;
    let mut i = 0usize;
    let mut mark = |name: &'static str| -> Result<(), AppError> {
        if !seen.insert(name) {
            return Err(AppError::input(
                "ARGUMENTS_INVALID",
                "Repeated report option.",
            ));
        }
        Ok(())
    };
    while i < args.len() {
        let arg = &args[i];
        if arg == "--help" || arg == "-h" {
            mark("help")?;
            help = true;
            i += 1;
        } else if arg == "--json" {
            mark("json")?;
            i += 1;
        } else if arg == "--force" {
            mark("force")?;
            force = true;
            i += 1;
        } else if let Some(rest) = arg.strip_prefix("--") {
            let (name, val) = if let Some((k, v)) = rest.split_once('=') {
                (k, Some(v.to_string()))
            } else {
                (rest, None)
            };
            let canonical = match name {
                "input" => "input",
                "output" => "output",
                _ => {
                    return Err(AppError::input(
                        "ARGUMENTS_INVALID",
                        "Invalid report arguments; inspect report render --help --json.",
                    ));
                }
            };
            mark(canonical)?;
            let v = match val {
                Some(v) => v,
                None => {
                    i += 1;
                    let Some(next) = args.get(i) else {
                        return Err(AppError::input(
                            "ARGUMENTS_INVALID",
                            "Invalid report arguments; inspect report render --help --json.",
                        ));
                    };
                    next.clone()
                }
            };
            if canonical == "input" {
                input = Some(v);
            } else {
                output = Some(v);
            }
            i += 1;
        } else {
            return Err(AppError::input(
                "ARGUMENTS_INVALID",
                "Invalid report arguments; inspect report render --help --json.",
            ));
        }
    }
    Ok(ReportFlags {
        help,
        force,
        input,
        output,
    })
}

pub fn run_report_command(
    args: &[String],
    cwd: &Path,
    package_root: Option<&Path>,
    stdin: &mut dyn Read,
) -> CliResult {
    let mut value = CommandResult::new("report render");
    let json_flag = args.iter().any(|a| a == "--json");
    let run = (|| -> Result<CliResult, AppError> {
        let action = args
            .first()
            .filter(|a| !a.starts_with('-'))
            .map(String::as_str);
        if let Some(a) = action
            && a != "render"
        {
            return Err(AppError::input(
                "CAPABILITY_UNSUPPORTED",
                "Supported report action: render.",
            ));
        }
        let flag_slice = if action.is_some() { &args[1..] } else { args };
        let flags = parse_report_flags(flag_slice)?;
        if action.is_none() || flags.help {
            return Ok(render_report_help(json_flag));
        }
        let (Some(in_path), Some(out_path)) = (
            flags.input.as_deref().filter(|s| !s.trim().is_empty()),
            flags.output.as_deref().filter(|s| !s.trim().is_empty()),
        ) else {
            return Err(AppError::input(
                "ARGUMENTS_INVALID",
                "report render requires --input and --output.",
            ));
        };
        let raw_input = read_command_input_from(cwd, in_path, stdin)?;
        let report = parse_research_report(&raw_input)?;
        let artifact =
            write_research_report(&report, out_path, flags.force, in_path, cwd, package_root)?;
        value.artifacts = vec![artifact];
        value.data = json!({
            "sections": report.sections.len(),
            "nodes": report.model.as_ref().map(|m| m.nodes.len()).unwrap_or(0),
            "edges": report.model.as_ref().map(|m| m.edges.len()).unwrap_or(0),
            "results": report.results.len(),
            "sources": report.sources.len(),
            "language": report.language,
        });
        value.outcome = "report_rendered".to_string();
        value.summary = "Interactive HTML report generated from the supplied content.".to_string();
        value.completeness = json!({
            "scope": "presentation_only",
            "offline": true,
            "scientificValidation": false,
            "translation": false,
            "pdf": "browser_print",
            "remoteMutation": false,
        });
        value.next_actions = vec![NextAction {
            description: "Open the HTML artifact, inspect model/details and language, then use Print / Save as PDF. Print includes all table rows and details.".to_string(),
            command: String::new(),
        }];
        attach_reply_template(&mut value, "operation-completed", package_root);
        Ok(render_result(&value, json_flag, 0))
    })();

    match run {
        Ok(res) => res,
        Err(err) => {
            let failure = command_failure(&err);
            value.status = "failed".to_string();
            value.summary = failure.message.clone();
            value.error = Some(CommandErrorBody {
                category: failure.category,
                code: failure.code,
                message: failure.message,
                http_status: None,
                service_code: None,
                timed_out: None,
            });
            value.next_actions = vec![NextAction {
                description: "Inspect the report input and file effects.".to_string(),
                command: "tiangong-lca report render --help --json".to_string(),
            }];
            attach_reply_template(&mut value, "command-failed", package_root);
            render_result(&value, json_flag, failure.exit_code)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn s_args(xs: &[&str]) -> Vec<String> {
        xs.iter().map(|s| (*s).to_string()).collect()
    }

    fn mk_dir(label: &str) -> PathBuf {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let p = std::env::temp_dir().join(format!(
            "tiangong-report-test-{label}-{}-{n}",
            std::process::id()
        ));
        fs::create_dir_all(p.join("assets").join("report")).unwrap();
        fs::write(p.join("assets/report/tiangong-lca-logo.svg"), b"<svg/>").unwrap();
        fs::write(p.join("assets/report/lifecycle-cover.webp"), b"RIFF").unwrap();
        p
    }

    #[test]
    fn report_formatting_helpers_validation_rendering_and_cli_cover_all_branches() {
        let dir = mk_dir("main");
        let mut empty_in = Cursor::new(Vec::<u8>::new());

        // Base64, number formatting, escaping, sign helpers
        assert_eq!(base64_standard_encode(b""), "");
        assert_eq!(base64_standard_encode(b"a"), "YQ==");
        assert_eq!(base64_standard_encode(b"ab"), "YWI=");
        assert_eq!(base64_standard_encode(b"abc"), "YWJj");
        assert_eq!(escape_html("&<>\"'"), "&amp;&lt;&gt;&quot;&#39;");
        assert_eq!(num_str(-0.0), "0");
        assert_eq!(num_str(1.5), "1.5");
        assert_eq!(js_sign(2.0), 1.0);
        assert_eq!(js_sign(-2.0), -1.0);
        assert_eq!(js_sign(0.0), 0.0);
        assert_eq!(format_sig_digits(0.0, 4, true), "0");
        assert_eq!(format_sig_digits(-0.0, 4, true), "-0");
        assert_eq!(format_sig_digits(123456.0, 4, true), "123,500");
        assert_eq!(format_sig_digits(99.95, 3, false), "100");
        assert_eq!(format_sig_digits(12.345, 4, false), "12.35");
        assert_eq!(format_sig_digits(0.0012345, 4, false), "0.001235");
        assert_eq!(format_sig_digits(-45.67, 3, false), "-45.7");
        assert_eq!(format_sig_digits(100.0, 4, true), "100");
        assert_eq!(round_to_precision_12(0.1 + 0.2), 0.3);
        assert_eq!(magnitude(&[0.0]), 1.0);
        assert!(load_brand_assets(None).is_err());
        let no_assets = mk_dir("no-assets");
        fs::remove_file(no_assets.join("assets/report/lifecycle-cover.webp")).unwrap();
        assert!(load_brand_assets(Some(&no_assets)).is_err());
        fs::remove_file(no_assets.join("assets/report/tiangong-lca-logo.svg")).unwrap();
        assert!(load_brand_assets(Some(&no_assets)).is_err());
        let _ = fs::remove_dir_all(&no_assets);
        assert!(!is_valid_id(""));
        assert!(!is_valid_id(&"a".repeat(81)));

        // Help & argument errors
        assert_eq!(
            run_report_command(&[], &dir, Some(&dir), &mut empty_in).exit_code,
            0
        );
        assert_eq!(
            run_report_command(
                &s_args(&["--help", "--json"]),
                &dir,
                Some(&dir),
                &mut empty_in
            )
            .exit_code,
            0
        );
        assert_eq!(
            run_report_command(&s_args(&["render", "-h"]), &dir, Some(&dir), &mut empty_in)
                .exit_code,
            0
        );
        for bad in [
            vec!["other"],
            vec!["render", "--help", "--help"],
            vec!["render", "--force", "--force"],
            vec!["render", "--input", "a.json", "--input", "b.json"],
            vec!["render", "--json", "--json"],
            vec!["render", "--bogus"],
            vec!["render", "--input"],
            vec!["render", "extra"],
            vec!["render", "--input", "a.json"],
            vec!["render", "--input", "missing.json", "--output", "out.html"],
        ] {
            let r = run_report_command(&s_args(&bad), &dir, Some(&dir), &mut empty_in);
            assert_eq!(r.exit_code, 2, "bad={bad:?}");
        }

        // Comprehensive rich report exercising:
        // - bilingual + plain + single-lang localized text, subtitle, language=en
        // - sections with >10-row filterable table + numeric cells + sources + deduped citations
        // - model with foreground & background nodes, cycle + forward + self-loop + backward + multi-edge exchange + reference exchanges + implicit exchange ports + non-reference edges
        // - results with summary true/false, context, method
        // - analysis contributions (positive & negative, with/without nodeId, with/without total, overflow ratio)
        // - analysis sensitivity (baseline != 0, baseline == 0 -> Δ, overflow ratio -> empty change)
        // - interpretation, limitations, sources with/without note/url
        let big_rows: Vec<Value> = (0..11)
            .map(|i| json!([{"en": format!("Row {i}"), "zh": format!("行 {i}")}, i]))
            .collect();
        let rich = json!({
            "title": { "en": "Rich <Study>", "zh": "综合研究" },
            "subtitle": { "en": "Only EN" },
            "language": "en",
            "sources": [
                { "id": "s1", "title": "Source 1", "url": "https://example.org/a", "note": "Note 1" },
                { "id": "s2", "title": { "zh": "来源2" } }
            ],
            "sections": [
                {
                    "title": { "en": "Overview", "zh": "概述" },
                    "body": "Body text",
                    "sources": ["s1", "s1", "s2"],
                    "table": {
                        "columns": ["Name", { "en": "Count", "zh": "数量" }],
                        "rows": big_rows
                    }
                },
                { "title": "Minimal section" }
            ],
            "model": {
                "referenceNodeId": "n1",
                "nodes": [
                    {
                        "id": "n1",
                        "label": { "en": "FG", "zh": "前景" },
                        "kind": "foreground",
                        "details": "Node 1 details",
                        "inputs": [
                            "Plain input",
                            { "id": "in1", "label": "Input 1", "amount": 2.0, "unit": "kg", "reference": true, "note": "ref note" },
                            { "id": "in2", "label": "Input 2", "amount": 3.0, "unit": "kWh" }
                        ],
                        "outputs": [
                            { "id": "out1", "label": "Out 1", "amount": 1.0, "unit": "kg", "reference": true },
                            { "id": "out2", "label": "Out 2", "amount": 5.0, "unit": "MJ" }
                        ],
                        "sources": ["s1"]
                    },
                    {
                        "id": "n2",
                        "label": "BG",
                        "kind": "background",
                        "inputs": [{ "id": "b_in", "label": "B in", "amount": 1.0, "unit": "kg" }],
                        "outputs": [{ "id": "b_out", "label": "B out", "amount": 1.0, "unit": "kg" }]
                    },
                    {
                        "id": "n3",
                        "label": "Cycle A",
                        "kind": "foreground",
                        "inputs": [{ "id": "c1_in", "label": "C1 in", "amount": 1.0, "unit": "kg" }],
                        "outputs": [{ "id": "c1_out", "label": "C1 out", "amount": 1.0, "unit": "kg" }]
                    },
                    {
                        "id": "n4",
                        "label": "Cycle B",
                        "kind": "background",
                        "inputs": [{ "id": "c2_in", "label": "C2 in", "amount": 1.0, "unit": "kg" }],
                        "outputs": [{ "id": "c2_out", "label": "C2 out", "amount": 1.0, "unit": "kg" }]
                    }
                ],
                "edges": [
                    { "id": "e1", "from": "n1", "to": "n2", "label": "Fwd 1", "amount": 1.0, "unit": "kg", "details": "Edge details", "exchanges": { "from": "out1", "to": "b_in" } },
                    { "id": "e2", "from": "n1", "to": "n2", "label": "Fwd 2", "exchanges": { "from": "out1", "to": "b_in" } },
                    { "id": "e3", "from": "n1", "to": "n2", "label": "Fwd 3", "unit": "MJ", "exchanges": { "from": "out2", "to": "b_in" } },
                    { "id": "e4", "from": "n2", "to": "n1", "label": "Back", "exchanges": { "from": "b_out", "to": "in2" } },
                    { "id": "e5", "from": "n1", "to": "n1", "label": "Self", "exchanges": { "from": "out2", "to": "out2" } },
                    { "id": "e6", "from": "n3", "to": "n4", "label": "Cyc 1", "exchanges": { "from": "c1_out", "to": "c2_in" } },
                    { "id": "e7", "from": "n4", "to": "n3", "label": "Cyc 2" },
                    { "id": "e8", "from": "n1", "to": "n2", "label": "RevPort", "exchanges": { "from": "in2", "to": "b_out" } }
                ]
            },
            "results": [
                { "label": "GWP", "value": 1234.5, "unit": "kg CO2-eq", "context": "1 unit", "method": "EF 3.1", "summary": true },
                { "label": "Energy", "value": 42.0, "unit": "MJ", "summary": true },
                { "label": "Water", "value": 0.5, "unit": "m3" }
            ],
            "analysis": {
                "contributions": [
                    {
                        "title": "Signed contribs",
                        "unit": "kg",
                        "total": 100.0,
                        "sources": ["s1"],
                        "items": [
                            { "label": "Part A", "value": 120.0, "nodeId": "n1" },
                            { "label": "Credit", "value": -20.0 }
                        ]
                    },
                    {
                        "title": "No total + overflow",
                        "unit": "kg",
                        "items": [{ "label": "Big", "value": 1e308 }]
                    },
                    {
                        "title": "Overflow ratio",
                        "unit": "kg",
                        "total": 1e-308,
                        "items": [{ "label": "Huge", "value": 1e308 }]
                    }
                ],
                "sensitivity": [
                    {
                        "title": "Nonzero baseline",
                        "unit": "kg",
                        "baseline": 100.0,
                        "sources": ["s2"],
                        "scenarios": [
                            { "label": "High", "value": 115.0, "description": "desc" },
                            { "label": "Low", "value": 90.0 }
                        ]
                    },
                    {
                        "title": "Zero baseline",
                        "unit": "kg",
                        "baseline": 0.0,
                        "scenarios": [
                            { "label": "Plus", "value": 2.5 },
                            { "label": "Minus", "value": -1.5 }
                        ]
                    },
                    {
                        "title": "Overflow sensitivity",
                        "unit": "kg",
                        "baseline": -1e308,
                        "scenarios": [{ "label": "Inf", "value": 1e308 }]
                    }
                ]
            },
            "interpretation": { "body": "Interp text", "sources": ["s1"] },
            "limitations": ["Limit 1"]
        });
        let in_file = dir.join("rich.json");
        fs::write(&in_file, serde_json::to_string(&rich).unwrap()).unwrap();
        let out_file = dir.join("rich.html");
        let r_ok = run_report_command(
            &s_args(&[
                "render",
                "--input",
                in_file.to_str().unwrap(),
                "--output",
                out_file.to_str().unwrap(),
                "--json",
            ]),
            &dir,
            Some(&dir),
            &mut empty_in,
        );
        assert_eq!(r_ok.exit_code, 0);
        let html = fs::read_to_string(&out_file).unwrap();
        assert!(html.contains("<!doctype html>"));
        assert!(html.contains("data-table"));
        assert!(html.contains("1,235"));

        // Without --force fails on existing output; with --force replaces it; stdin input also works
        let r_exists = run_report_command(
            &s_args(&[
                "render",
                &format!("--input={}", in_file.to_str().unwrap()),
                &format!("--output={}", out_file.to_str().unwrap()),
            ]),
            &dir,
            Some(&dir),
            &mut empty_in,
        );
        assert_eq!(r_exists.exit_code, 1);

        let minimal_stdin = json!({
            "title": "Minimal",
            "model": {
                "nodes": [{ "id": "bg1", "label": "Only BG", "kind": "background" }]
            },
            "results": [{ "label": "Only", "value": 5.0, "unit": "kg", "summary": false }]
        });
        let mut stdin_cur = Cursor::new(serde_json::to_vec(&minimal_stdin).unwrap());
        let r_force = run_report_command(
            &s_args(&[
                "render",
                "--input",
                "-",
                "--output",
                out_file.to_str().unwrap(),
                "--force",
                "--json",
            ]),
            &dir,
            Some(&dir),
            &mut stdin_cur,
        );
        assert_eq!(r_force.exit_code, 0);

        // Minimal report with zero sections (empty layout) and fallback title when lang key absent
        let empty_sec = parse_research_report(&json!({ "title": { "en": "EnOnly" } })).unwrap();
        let empty_html = render_research_report(&empty_sec, Some(&dir)).unwrap();
        assert!(empty_html.contains("<title>EnOnly</title>"));
        let fg_default = parse_research_report(&json!({
            "title": "T",
            "model": { "nodes": [{ "id": "bg", "label": "B", "kind": "background" }, { "id": "fg", "label": "F" }] }
        }))
        .unwrap();
        let fg_html = render_research_report(&fg_default, Some(&dir)).unwrap();
        assert!(fg_html.contains("data-default-process=\"node-fg\""));

        // Same input/output path, missing brand assets, unwritable parent, invalid temp open, invalid JSON input via CLI
        assert_eq!(
            run_report_command(
                &s_args(&[
                    "render",
                    "--input",
                    in_file.to_str().unwrap(),
                    "--output",
                    in_file.to_str().unwrap(),
                    "--force",
                ]),
                &dir,
                Some(&dir),
                &mut empty_in,
            )
            .exit_code,
            2
        );
        assert_eq!(
            run_report_command(
                &s_args(&[
                    "render",
                    "--input",
                    in_file.to_str().unwrap(),
                    "--output",
                    dir.join("no-pkg.html").to_str().unwrap(),
                ]),
                &dir,
                None,
                &mut empty_in,
            )
            .exit_code,
            1
        );
        assert_eq!(
            run_report_command(
                &s_args(&[
                    "render",
                    "--input",
                    in_file.to_str().unwrap(),
                    "--output",
                    in_file.join("nested.html").to_str().unwrap(),
                ]),
                &dir,
                Some(&dir),
                &mut empty_in,
            )
            .exit_code,
            1
        );
        assert_eq!(
            run_report_command(
                &s_args(&[
                    "render",
                    "--input",
                    in_file.to_str().unwrap(),
                    "--output",
                    dir.join("bad\0out.html").to_str().unwrap(),
                ]),
                &dir,
                Some(&dir),
                &mut empty_in,
            )
            .exit_code,
            1
        );
        assert!(write_research_report(&empty_sec, "/", true, "in.json", &dir, Some(&dir)).is_err());
        let mut bad_stdin = Cursor::new(b"{\"title\":1}".to_vec());
        assert_eq!(
            run_report_command(
                &s_args(&[
                    "render",
                    "--input",
                    "-",
                    "--output",
                    dir.join("bad-in.html").to_str().unwrap(),
                ]),
                &dir,
                Some(&dir),
                &mut bad_stdin,
            )
            .exit_code,
            2
        );

        // Every parse_research_report validation error branch
        for bad_doc in [
            json!(1),
            json!({ "title": "x", "extra": 1 }),
            json!({ "title": "   " }),
            json!({ "title": 1 }),
            json!({ "title": {} }),
            json!({ "title": { "en": "  " } }),
            json!({ "title": "x", "subtitle": 1 }),
            json!({ "title": "x", "language": "fr" }),
            json!({ "title": "x", "sources": "bad" }),
            json!({ "title": "x", "sources": [1] }),
            json!({ "title": "x", "sources": [{ "id": 1, "title": "t" }] }),
            json!({ "title": "x", "sources": [{ "id": "s1", "title": 1 }] }),
            json!({ "title": "x", "sources": [{ "id": "s1", "title": "t", "note": 1 }] }),
            json!({ "title": "x", "sources": [{ "id": "s1", "title": "t", "url": 1 }] }),
            json!({ "title": "x", "sources": [{ "id": "s1", "title": "t", "url": "not-url" }] }),
            json!({ "title": "x", "sources": [{ "id": "s1", "title": "t", "url": "ftp://example.com" }] }),
            json!({ "title": "x", "sources": [{ "id": "s1", "title": "t", "url": "https://u:p@example.com" }] }),
            json!({ "title": "x", "sources": [{ "id": "-bad", "title": "t" }] }),
            json!({ "title": "x", "sources": [{ "id": "s1", "title": "t" }, { "id": "s1", "title": "t2" }] }),
            json!({ "title": "x", "interpretation": 1 }),
            json!({ "title": "x", "interpretation": { "body": 1 } }),
            json!({ "title": "x", "interpretation": { "body": "b", "sources": ["missing"] } }),
            json!({ "title": "x", "sections": "bad" }),
            json!({ "title": "x", "sections": [1] }),
            json!({ "title": "x", "sections": [{ "title": 1 }] }),
            json!({ "title": "x", "sections": [{ "title": "s", "body": 1 }] }),
            json!({ "title": "x", "sections": [{ "title": "s", "sources": "bad" }] }),
            json!({ "title": "x", "sections": [{ "title": "s", "sources": [1] }] }),
            json!({ "title": "x", "sections": [{ "title": "s", "sources": ["missing"] }] }),
            json!({ "title": "x", "sections": [{ "title": "s", "table": 1 }] }),
            json!({ "title": "x", "sections": [{ "title": "s", "table": { "columns": "bad", "rows": [] } }] }),
            json!({ "title": "x", "sections": [{ "title": "s", "table": { "columns": [1], "rows": [] } }] }),
            json!({ "title": "x", "sections": [{ "title": "s", "table": { "columns": [], "rows": [] } }] }),
            json!({ "title": "x", "sections": [{ "title": "s", "table": { "columns": ["a"], "rows": "bad" } }] }),
            json!({ "title": "x", "sections": [{ "title": "s", "table": { "columns": ["a"], "rows": [1] } }] }),
            json!({ "title": "x", "sections": [{ "title": "s", "table": { "columns": ["a"], "rows": [[1, 2]] } }] }),
            json!({ "title": "x", "sections": [{ "title": "s", "table": { "columns": ["a"], "rows": [[{}]] } }] }),
            json!({ "title": "x", "model": 1 }),
            json!({ "title": "x", "model": { "nodes": "bad" } }),
            json!({ "title": "x", "model": { "nodes": [] } }),
            json!({ "title": "x", "model": { "nodes": [1] } }),
            json!({ "title": "x", "model": { "nodes": [{ "id": 1, "label": "N" }] } }),
            json!({ "title": "x", "model": { "nodes": [{ "id": "n1", "label": 1 }] } }),
            json!({ "title": "x", "model": { "nodes": [{ "id": "n1", "label": "N", "kind": "bad" }] } }),
            json!({ "title": "x", "model": { "nodes": [{ "id": "n1", "label": "N", "details": 1 }] } }),
            json!({ "title": "x", "model": { "nodes": [{ "id": "n1", "label": "N", "sources": ["missing"] }] } }),
            json!({ "title": "x", "model": { "nodes": [{ "id": "n1", "label": "N", "inputs": "bad" }] } }),
            json!({ "title": "x", "model": { "nodes": [{ "id": "n1", "label": "N", "inputs": [1] }] } }),
            json!({ "title": "x", "model": { "nodes": [{ "id": "n1", "label": "N", "inputs": [{ "id": "x", "extra": 1 }] }] } }),
            json!({ "title": "x", "model": { "nodes": [{ "id": "n1", "label": "N", "inputs": [{ "id": 1, "label": "L", "amount": 1, "unit": "kg" }] }] } }),
            json!({ "title": "x", "model": { "nodes": [{ "id": "n1", "label": "N", "inputs": [{ "id": "x", "label": 1, "amount": 1, "unit": "kg" }] }] } }),
            json!({ "title": "x", "model": { "nodes": [{ "id": "n1", "label": "N", "inputs": [{ "id": "x", "label": "L", "amount": 1, "unit": 1 }] }] } }),
            json!({ "title": "x", "model": { "nodes": [{ "id": "n1", "label": "N", "inputs": [{ "id": "x", "label": "L", "amount": 1, "unit": "kg", "note": 1 }] }] } }),
            json!({ "title": "x", "model": { "nodes": [{ "id": "n1", "label": "N", "inputs": [{ "id": "x", "label": "L", "amount": 1, "unit": "kg", "reference": "bad" }] }] } }),
            json!({ "title": "x", "model": { "nodes": [{ "id": "n1", "label": "N", "inputs": [{ "id": "x", "label": "L", "amount": "bad", "unit": "kg" }] }] } }),
            json!({ "title": "x", "model": { "nodes": [{ "id": "n1", "label": "N", "outputs": "bad" }] } }),
            json!({ "title": "x", "model": { "nodes": [{ "id": "n1", "label": "N", "inputs": [{ "id": "x", "label": "L", "amount": 1, "unit": "kg" }], "outputs": [{ "id": "x", "label": "L", "amount": 1, "unit": "kg" }] }] } }),
            json!({ "title": "x", "model": { "nodes": [{ "id": "n1", "label": "N" }, { "id": "n1", "label": "N2" }] } }),
            json!({ "title": "x", "model": { "nodes": [{ "id": "n1", "label": "N" }], "referenceNodeId": 1 } }),
            json!({ "title": "x", "model": { "nodes": [{ "id": "n1", "label": "N" }], "referenceNodeId": "missing" } }),
            json!({ "title": "x", "model": { "nodes": [{ "id": "n1", "label": "N" }], "edges": "bad" } }),
            json!({ "title": "x", "model": { "nodes": [{ "id": "n1", "label": "N" }], "edges": [1] } }),
            json!({ "title": "x", "model": { "nodes": [{ "id": "n1", "label": "N" }], "edges": [{ "id": "e1", "from": 1, "to": "n1", "label": "E" }] } }),
            json!({ "title": "x", "model": { "nodes": [{ "id": "n1", "label": "N" }], "edges": [{ "id": "e1", "from": "n1", "to": 1, "label": "E" }] } }),
            json!({ "title": "x", "model": { "nodes": [{ "id": "n1", "label": "N" }], "edges": [{ "id": "e1", "from": "n1", "to": "missing", "label": "E" }] } }),
            json!({ "title": "x", "model": { "nodes": [{ "id": "n1", "label": "N" }], "edges": [{ "id": "e1", "from": "n1", "to": "n1", "label": "E", "exchanges": 1 }] } }),
            json!({ "title": "x", "model": { "nodes": [{ "id": "n1", "label": "N" }], "edges": [{ "id": "e1", "from": "n1", "to": "n1", "label": "E", "exchanges": { "from": 1, "to": "x" } }] } }),
            json!({ "title": "x", "model": { "nodes": [{ "id": "n1", "label": "N" }], "edges": [{ "id": "e1", "from": "n1", "to": "n1", "label": "E", "exchanges": { "from": "x", "to": 1 } }] } }),
            json!({ "title": "x", "model": { "nodes": [{ "id": "n1", "label": "N", "outputs": [{ "id": "o1", "label": "O", "amount": 1, "unit": "kg" }] }], "edges": [{ "id": "e1", "from": "n1", "to": "n1", "label": "E", "exchanges": { "from": "bad", "to": "o1" } }] } }),
            json!({ "title": "x", "model": { "nodes": [{ "id": "n1", "label": "N", "outputs": [{ "id": "o1", "label": "O", "amount": 1, "unit": "kg" }] }], "edges": [{ "id": "e1", "from": "n1", "to": "n1", "label": "E", "exchanges": { "from": "o1", "to": "bad" } }] } }),
            json!({ "title": "x", "model": { "nodes": [{ "id": "n1", "label": "N" }], "edges": [{ "id": "e1", "from": "n1", "to": "n1", "label": "E", "amount": "bad" }] } }),
            json!({ "title": "x", "model": { "nodes": [{ "id": "n1", "label": "N" }], "edges": [{ "id": "e1", "from": "n1", "to": "n1", "label": "E", "unit": 1 }] } }),
            json!({ "title": "x", "model": { "nodes": [{ "id": "n1", "label": "N" }], "edges": [{ "id": 1, "from": "n1", "to": "n1", "label": "E" }] } }),
            json!({ "title": "x", "model": { "nodes": [{ "id": "n1", "label": "N" }], "edges": [{ "id": "e1", "from": "n1", "to": "n1", "label": 1 }] } }),
            json!({ "title": "x", "model": { "nodes": [{ "id": "n1", "label": "N" }], "edges": [{ "id": "e1", "from": "n1", "to": "n1", "label": "E", "details": 1 }] } }),
            json!({ "title": "x", "model": { "nodes": [{ "id": "n1", "label": "N" }], "edges": [{ "id": "e1", "from": "n1", "to": "n1", "label": "E" }, { "id": "e1", "from": "n1", "to": "n1", "label": "E2" }] } }),
            json!({ "title": "x", "results": "bad" }),
            json!({ "title": "x", "results": [1] }),
            json!({ "title": "x", "results": [{ "label": 1, "value": 1, "unit": "kg" }] }),
            json!({ "title": "x", "results": [{ "label": "R", "value": "bad", "unit": "kg" }] }),
            json!({ "title": "x", "results": [{ "label": "R", "value": 1, "unit": 1 }] }),
            json!({ "title": "x", "results": [{ "label": "R", "value": 1, "unit": "kg", "method": 1 }] }),
            json!({ "title": "x", "results": [{ "label": "R", "value": 1, "unit": "kg", "context": 1 }] }),
            json!({ "title": "x", "results": [{ "label": "R", "value": 1, "unit": "kg", "summary": "yes" }] }),
            json!({ "title": "x", "analysis": 1 }),
            json!({ "title": "x", "analysis": { "contributions": "bad" } }),
            json!({ "title": "x", "analysis": { "contributions": [1] } }),
            json!({ "title": "x", "analysis": { "contributions": [{ "title": "C", "unit": "kg", "items": "bad" }] } }),
            json!({ "title": "x", "analysis": { "contributions": [{ "title": "C", "unit": "kg", "items": [] }] } }),
            json!({ "title": "x", "analysis": { "contributions": [{ "title": "C", "unit": "kg", "items": [1] }] } }),
            json!({ "title": "x", "analysis": { "contributions": [{ "title": "C", "unit": "kg", "items": [{ "label": "I", "value": 1, "nodeId": 1 }] }] } }),
            json!({ "title": "x", "analysis": { "contributions": [{ "title": "C", "unit": "kg", "items": [{ "label": "I", "value": 1, "nodeId": "missing" }] }] } }),
            json!({ "title": "x", "analysis": { "contributions": [{ "title": "C", "unit": "kg", "items": [{ "label": 1, "value": 1 }] }] } }),
            json!({ "title": "x", "analysis": { "contributions": [{ "title": "C", "unit": "kg", "items": [{ "label": "I", "value": "bad" }] }] } }),
            json!({ "title": "x", "analysis": { "contributions": [{ "title": "C", "unit": "kg", "total": "bad", "items": [{ "label": "I", "value": 1 }] }] } }),
            json!({ "title": "x", "analysis": { "contributions": [{ "title": 1, "unit": "kg", "items": [{ "label": "I", "value": 1 }] }] } }),
            json!({ "title": "x", "analysis": { "contributions": [{ "title": "C", "sources": ["missing"], "unit": "kg", "items": [{ "label": "I", "value": 1 }] }] } }),
            json!({ "title": "x", "analysis": { "contributions": [{ "title": "C", "unit": 1, "items": [{ "label": "I", "value": 1 }] }] } }),
            json!({ "title": "x", "analysis": { "sensitivity": "bad" } }),
            json!({ "title": "x", "analysis": { "sensitivity": [1] } }),
            json!({ "title": "x", "analysis": { "sensitivity": [{ "title": "S", "unit": "kg", "baseline": 1, "scenarios": "bad" }] } }),
            json!({ "title": "x", "analysis": { "sensitivity": [{ "title": "S", "unit": "kg", "baseline": 1, "scenarios": [] }] } }),
            json!({ "title": "x", "analysis": { "sensitivity": [{ "title": "S", "unit": "kg", "baseline": 1, "scenarios": [1] }] } }),
            json!({ "title": "x", "analysis": { "sensitivity": [{ "title": "S", "unit": "kg", "baseline": 1, "scenarios": [{ "label": 1, "value": 2 }] }] } }),
            json!({ "title": "x", "analysis": { "sensitivity": [{ "title": "S", "unit": "kg", "baseline": 1, "scenarios": [{ "label": "A", "value": "bad" }] }] } }),
            json!({ "title": "x", "analysis": { "sensitivity": [{ "title": "S", "unit": "kg", "baseline": 1, "scenarios": [{ "label": "A", "value": 2, "description": 1 }] }] } }),
            json!({ "title": "x", "analysis": { "sensitivity": [{ "title": 1, "unit": "kg", "baseline": 1, "scenarios": [{ "label": "A", "value": 2 }] }] } }),
            json!({ "title": "x", "analysis": { "sensitivity": [{ "title": "S", "sources": ["missing"], "unit": "kg", "baseline": 1, "scenarios": [{ "label": "A", "value": 2 }] }] } }),
            json!({ "title": "x", "analysis": { "sensitivity": [{ "title": "S", "unit": 1, "baseline": 1, "scenarios": [{ "label": "A", "value": 2 }] }] } }),
            json!({ "title": "x", "analysis": { "sensitivity": [{ "title": "S", "unit": "kg", "baseline": "bad", "scenarios": [{ "label": "A", "value": 2 }] }] } }),
            json!({ "title": "x", "limitations": "bad" }),
            json!({ "title": "x", "limitations": [1] }),
        ] {
            assert_eq!(
                parse_research_report(&bad_doc).err().unwrap().code,
                "REPORT_INPUT_INVALID",
                "bad_doc={bad_doc}"
            );
        }

        let _ = fs::remove_dir_all(&dir);
    }
}
