// The Auto mode window: the conversation with its cards, the instruction editor and the Media panel.

import { h, clear, button, icon, iconButton, Icons, checkbox, select, debounce, duration, fileName, usd, spinner, emptyState, type Child } from '../dom';
import { core, request } from '../bridge';
import { effect, Signal } from '../store';
import { assistantAvailable, assistantChecked, assistantSetupProblem, environment, readiness, settings } from '../app-state';
import { confirm, openFolders, prompt, sheet } from '../dialogs';
import { copyText, markdownText } from '../text-tools';
import { SpecEditor, droppedPaths, FORMATTING, type SlashBlock } from './editor';
import { messageView } from './inspector/claude';
import { outputCard, runTab } from './inspector/run';
import { STATUS_LABEL, type AutoCard, type AutoStart, type MediaItem, type RunRecord, type RunResults } from '../types';
import type { ProjectWindow } from './window';
import type { ChatMessage } from './assistant';

const EXAMPLES = [
  'A 30-second teaser for our new release, for LinkedIn. Upbeat, with a voice-over.',
  'A two-minute tutorial that shows how to set up the app, step by step.',
  'Cut my clips into a vertical highlight reel with music and no voice-over. Use only my media.',
];

export interface AutoView {
  el: HTMLElement;
  editor: SpecEditor;
  send(): void;
  toggleMedia(): void;
  /** Ctrl+Alt+R: the Media panel with the Reference tab (BUG-candid-wren-J4VX). */
  showReference(): void;
}

export function autoView(w: ProjectWindow, thumb: (m: MediaItem) => HTMLElement, splitter: HTMLElement): AutoView {
  const d = w.doc;
  const a = w.assistant;
  const auto = w.auto;
  const text = new Signal('');

  // MARK: Instruction editor

  const pickMedia: SlashBlock = { command: 'media', title: 'Media item', snippet: '', run: async (ed) => {
    const s = sheet('Insert media');
    s.body.append(d.p.media.length
      ? h('div', null, d.p.media.map((m) => h('button', { class: 'link-row', onclick: () => s.close(m) }, thumb(m), name(m))))
      : h('p', { class: 'muted' }, 'Add media in the Media panel first.'));
    s.footer.append(button('Cancel', () => s.close()));
    const m: MediaItem | undefined = await s.done;
    if (m) ed.insert(`![${name(m).replace(/\.[^.]+$/, '')}](media:${m.id})`);
  } };
  const labelled = ([command, title]: string[]): SlashBlock => ({ command, title, snippet: `**${title}:** ` });
  const blocks = [pickMedia, ...[['length', 'Length'], ['audience', 'Audience'], ['tone', 'Tone'], ['cta', 'Call to action']].map(labelled)];
  const textEditor = (host: HTMLElement, value: string, label: string, onChange: (t: string) => void) =>
    new SpecEditor(host, value, { onChange, onCursor: () => {}, addMedia: (f) => d.addMedia(f), addPastedImage: (b) => d.addPastedImage(b) },
      { label, placeholder: 'Describe the video you want. Type / for commands, Ctrl+Enter to send.', blocks: [...blocks, ...FORMATTING] });

  const editorHost = h('div', { class: 'auto-editor' });
  const editor = textEditor(editorHost, '', 'Instruction', (t) => (text.value = t));
  const setText = (t: string) => {
    editor.setText(t, true);
    editor.focus();
  };
  const send = () => {
    const t = editor.text.trim();
    if (!t || a.running.value || auto.busyElsewhere.value || !assistantAvailable()) return;
    editor.setText('', true);
    auto.send(t);
  };
  const editPrompt = async () => {
    const s = sheet('Prompt', { wide: true });
    const host = h('div', { class: 'auto-editor prompt' });
    const ed = textEditor(host, d.p.prompt ?? '', 'Prompt', () => {});
    s.body.append(host);
    s.footer.append(button('Cancel', () => s.close()), button('Save', () => s.close(ed.text.trim()), { appearance: 'primary' }));
    const t: string | undefined = await s.done;
    ed.view.destroy();
    if (t && t !== d.p.prompt) auto.setPrompt(t);
  };
  const note = h('div', { class: 'note warn small' });
  const buttons = h('div', { class: 'row end' });
  const hasText = new Signal(false);
  text.subscribe((t) => {
    if (hasText.value !== !!t.trim()) hasText.value = !!t.trim();
  }, false);
  effect([hasText, a.running, w.runs.live, environment, settings, readiness, auto.busyElsewhere, auto.queued], () => {
    const live = !!w.runs.live.value;
    const problem = assistantChecked() && !assistantAvailable() ? assistantSetupProblem() : null;
    const n = auto.queued.value.length;
    note.textContent = auto.busyElsewhere.value ? 'This project is busy in another window.' : problem ? `${problem.title}. ${problem.detail}` : n ? `${n} message${n === 1 ? '' : 's'} will be sent when the run ends.` : '';
    note.hidden = !note.textContent;
    clear(buttons,
      button('Prompt', editPrompt, { glyph: Icons.edit, title: 'Edit the full prompt' }),
      h('span', { class: 'grow' }),
      a.running.value ? button('Stop', () => a.stop(), { glyph: Icons.stop }) : null,
      button(live ? 'Send after run' : 'Send', send, { appearance: 'primary', glyph: Icons.send, title: 'Send (Ctrl+Enter)', disabled: !hasText.value || a.running.value || !!problem || auto.busyElsewhere.value }));
  });

  // MARK: Conversation

  const log = h('div', { class: 'transcript auto-log', role: 'log', 'aria-live': 'polite', 'aria-label': 'Conversation with the Assistant' });
  // Entries are rebuilt only when they change, so a playing video or a half-filled answer stays.
  const cache = new Map<unknown, { sig: string; el: HTMLElement }>();
  const keep = (key: unknown, sig: string, build: () => HTMLElement) => {
    const old = cache.get(key);
    if (old?.sig === sig) return old.el;
    const el = build();
    cache.set(key, { sig, el });
    return el;
  };

  effect([auto.on, a.sessions, a.current, a.running, auto.check, auto.checking, w.runs.live, d.project], () => {
    if (!auto.on.value) return;
    const msgs = a.session()?.messages ?? [];
    const shown = new Set(msgs.map((m) => m.auto?.run));
    const els = msgs.map((m) => (m.auto?.run ? runEntry(m.auto.run) : keep(m, JSON.stringify(m), () => (m.role === 'auto' ? row(m) : messageView(a, m)))));
    // runs this computer's conversation doesn't know
    for (const r of d.p.runs) if (r.run_config === 'rc_auto' && r.kind === 'production' && !shown.has(r.id)) els.push(runEntry(r.id));
    const c = auto.check.value;
    const live = !!w.runs.live.value;
    for (const r of auto.resolved) els.push(keep(`resolved:${r.id}`, '', () => h('div', { class: 'auto-card resolved' }, icon(Icons.checkCircle, 'ok'), ` Resolved: ${r.title}`)));
    for (const x of c?.cards ?? []) els.push(keep(`card:${x.id}`, JSON.stringify(x), () => critical(x)));
    if (a.running.value || (auto.checking.value && !c?.start)) els.push(keep('working', String(a.running.value), () => h('div', { class: 'muted small' }, spinner('Working'), a.running.value ? ' The Assistant is working…' : ' Checking…')));
    else if (c?.start && !live) els.push(keep('start', JSON.stringify([c.start, auto.checking.value]), () => startCard(c.start!)));
    if (!els.length) els.push(keep('empty', '', () => emptyState('Describe the video you want', 'Attach footage, screenshots or audio on the left. I’ll ask what I need to know.', h('div', { class: 'starters' }, EXAMPLES.map((t) => button(t, () => setText(t)))))));
    const atEnd = log.scrollHeight - log.scrollTop - log.clientHeight < 80;
    els.forEach((el, i) => log.children[i] !== el && log.insertBefore(el, log.children[i] ?? null));
    while (log.children.length > els.length) log.lastChild!.remove();
    if (atEnd) log.scrollTop = log.scrollHeight;
  });

  function row(m: ChatMessage): HTMLElement {
    const x = m.auto!;
    const undo = x.round && !x.undone
      ? button('Undo', async () => {
          if (!(await auto.undo(x.round!))) return;
          x.undone = true;
          a.sessions.emit();
          a.persist();
        }, { appearance: 'subtle' })
      : null;
    return h('div', { class: 'row top auto-row' },
      h('details', { class: 'msg tool grow' }, h('summary', null, icon(x.round ? Icons.wrench : Icons.document), ` ${m.text}${x.undone ? ' (undone)' : ''}`), h('ul', null, (x.fixed ?? x.sections ?? []).map((t) => h('li', null, t)))),
      undo, x.sections ? button('Show spec', () => auto.setMode('expert'), { appearance: 'subtle' }) : null);
  }

  function critical(c: AutoCard): HTMLElement {
    const act = async () => {
      if (c.action === 'settings') request('shell.open_window', { kind: 'settings', options: { pane: c.target ?? 'general' } });
      else if (c.action === 'relink' && c.target) {
        await w.locate(c.target);
        auto.recheck();
      } else if (c.action === 'output_folder') {
        const [dir] = await openFolders('Output folder');
        if (dir) auto.choose({ output_folder: dir });
      } else if (c.action === 'credit_cap') {
        const v = Number(await prompt('Raise the credit cap', 'ElevenLabs credits this run may use'));
        if (v > 0) auto.choose({ credit_cap: Math.round(v) });
      }
    };
    return h('section', { class: 'auto-card critical', role: 'alert' },
      h('strong', { class: 'danger' }, icon(Icons.error), ' Critical · Blocks the run'), h('h3', null, c.title), h('p', null, c.detail),
      c.button ? h('div', { class: 'row end' }, button(c.button, act, { appearance: 'primary' })) : null);
  }

  function startCard(s: AutoStart): HTMLElement {
    const chosen = () => s.outputs.filter((o) => o.selected).map((o) => o.id);
    const startBtn = button('Start', () => auto.start(), { appearance: 'primary', glyph: Icons.play, disabled: auto.checking.value || !chosen().length });
    const e = s.estimates;
    const all = h('details', { class: 'grow' }, h('summary', { class: 'small' }, 'More outputs'));
    const boxes = s.outputs.map((o) => checkbox(o.name, o.selected, (v) => {
      o.selected = v;
      // at least one output: nothing to check until there is one
      if (chosen().length) auto.choose({ outputs: chosen() });
      else startBtn.setAttribute('disabled', '');
    }));
    const main = boxes.filter((_, i) => s.outputs[i].selected || d.p.output_configs.some((c) => c.id === s.outputs[i].id));
    all.append(...boxes.filter((b) => !main.includes(b)));
    return h('section', { class: 'auto-card', 'aria-label': 'Ready to start' },
      h('h3', null, 'Ready to start'),
      h('div', { class: 'field' }, h('span', null, 'Outputs'), main, all.children.length > 1 ? all : null),
      h('div', { class: 'field' }, h('span', null, 'Brand'), select([['', 'None'], ...s.brands.map((b) => [b.id, b.name] as [string, string])], s.brand, (v) => auto.choose({ brand: v }), { 'aria-label': 'Brand' })),
      h('p', { class: 'small' }, `${duration(e.duration_s)} · about ${usd(e.claude_usd_low)}–${usd(e.claude_usd_high)} · about ${e.eleven_credits} ElevenLabs credits`),
      h('div', { class: 'row' }, h('span', { class: 'path grow', title: s.output_folder }, s.output_folder), button('Change…', async () => {
        const [dir] = await openFolders('Output folder');
        if (dir) auto.choose({ output_folder: dir });
      }, { appearance: 'subtle' })),
      s.notes.length ? h('ul', { class: 'small muted' }, s.notes.map((n) => h('li', null, n))) : null,
      h('div', { class: 'row end' }, auto.checking.value ? spinner('Checking') : null, button('Not yet', () => (auto.check.value = null)), startBtn));
  }

  function runEntry(id: string): HTMLElement {
    const r = d.p.runs.find((x) => x.id === id);
    return keep(`run:${id}`, `${r?.status}${r?.folder}`, () => {
      const el = h('section', { class: 'auto-run-result' }, h('div', { class: `row small status ${r?.status ?? 'running'}` }, icon(r?.status === 'failed' ? Icons.error : Icons.video), STATUS_LABEL[r?.status ?? 'running'] ?? ''));
      if (r && r.status !== 'running') core<RunResults>('run.results', { folder: r.folder }).then((x) => showResults(el, r, x)).catch(() => {});
      return el;
    });
  }

  function showResults(el: HTMLElement, r: RunRecord, x: RunResults) {
    const add = (...c: Child[]) => clear(el, ...Array.from(el.childNodes), ...c);
    if (r.status === 'failed' || r.status === 'cancelled') {
      const reason = x.run?.message ?? (r.status === 'cancelled' ? 'The run was stopped.' : 'The run didn’t finish.');
      add(h('p', null, reason), h('div', { class: 'row' }, button('Try again', () => auto.retry(), { glyph: Icons.rerun }), button('Ask the Assistant', () => setText(`The run failed: ${reason} Fix it and try again.`))));
      return;
    }
    const summary = x.summary?.trim();
    const first = summary?.split(/\n\s*\n/).find((p) => !p.startsWith('#')) ?? '';
    add(!x.exists ? h('p', { class: 'muted' }, `The run folder has moved: ${r.folder}`) : x.outputs.map(outputCard),
      summary ? h('details', null, h('summary', null, first.replace(/^#+.*\n/, '').slice(0, 300) || 'Summary'), markdownText(summary)) : null);
  }

  // MARK: Media panel

  const list = h('div', { class: 'auto-media-list' });
  const pending = new Map<string, string>();
  const saveNotes = debounce(() => {
    if (!pending.size) return;
    d.update((p) => p.media.forEach((m) => pending.has(m.id) && (m.notes = pending.get(m.id)!.trim() || null)), { outputs: false });
    pending.clear();
  }, 1000);
  let drawn = '';
  effect([d.project, d.resolutions], () => {
    // not on every edit: a description being typed keeps the focus
    const key = JSON.stringify([d.p.media.map((m) => [m.id, m.probe?.duration_s, m.paths.absolute]), d.resolutions.value.map((r) => r.status)]);
    if (key === drawn) return;
    drawn = key;
    clear(list, d.p.media.length ? d.p.media.map(mediaRow) : emptyState('No media yet', 'Drop files here. They stay where they are, never copied.'));
  });

  function mediaRow(m: MediaItem): HTMLElement {
    const r = d.resolution(m.id);
    const status = r?.status === 'missing' || r?.status === 'changed' ? r.status : 'ok';
    const notes = h('textarea', { rows: 1, placeholder: 'Description', 'aria-label': `Description of ${name(m)}`, value: pending.get(m.id) ?? m.notes ?? '' }) as HTMLTextAreaElement;
    notes.addEventListener('input', () => {
      notes.rows = Math.min(5, Math.max(1, notes.value.split('\n').length));
      pending.set(m.id, notes.value);
      saveNotes();
    });
    notes.addEventListener('blur', () => saveNotes.flush());
    const menu = async (e: Event) => {
      e.preventDefault();
      const c = await confirm(name(m), r?.path ?? '', ['Show in Explorer', 'Open', 'Copy Media Link', 'Remove from Project', 'Cancel']);
      if (c === 0 && r?.path) request('shell.reveal', { path: r.path });
      else if (c === 1 && r?.path) request('shell.open', { path: r.path });
      else if (c === 2) copyText(`![${name(m)}](media:${m.id})`);
      else if (c === 3) d.removeMedia(m.id);
    };
    return h('div', { class: 'auto-media-item', oncontextmenu: menu },
      h('div', { class: 'row' }, thumb(m), h('div', { class: 'grow' }, h('div', { class: 'name' }, name(m)), h('div', { class: 'muted small' }, m.kind, m.probe?.duration_s ? ` · ${duration(m.probe.duration_s)}` : '')),
        h('span', { class: `badge ${status === 'missing' ? 'danger' : status === 'changed' ? 'warn' : 'ok'}` }, status === 'missing' ? 'Missing' : status === 'changed' ? 'Changed' : 'OK'), iconButton(Icons.more, `Actions for ${name(m)}`, menu)),
      status === 'missing' ? button('Relink…', () => w.showRelink()) : null,
      notes);
  }

  const add = async () => {
    const c = await confirm('Add media', 'Files stay where they are.', ['Files…', 'Folder…', 'Cancel']);
    if (c === 0) w.addMediaDialog();
    else if (c === 1) w.addMediaFolderDialog();
  };
  // MARK: Reference tab (BUG-candid-wren-J4VX): folders and files the Assistant may read

  const refList = h('div', { class: 'auto-media-list auto-reference-list' });
  let refDrawn = '';
  effect([d.project], async () => {
    const entries = d.p.assistant_folders ?? [];
    const key = JSON.stringify(entries);
    if (key === refDrawn) return;
    refDrawn = key;
    const info = entries.length ? await core<{ path: string; kind: string }[]>('assistant.reference_entries', { paths: entries }).catch(() => entries.map((path) => ({ path, kind: 'folder' }))) : [];
    if (key !== refDrawn) return;
    clear(refList, info.length ? info.map(referenceRow) : emptyState('Nothing shared yet', 'Add briefs, docs or source folders the Assistant should read. Media folders are already readable.'));
  });

  function referenceRow(r: { path: string; kind: string }): HTMLElement {
    const menu = async (e: Event) => {
      e.preventDefault();
      const c = await confirm(fileName(r.path), r.path, ['Show in Explorer', 'Remove', 'Cancel']);
      if (c === 0) request('shell.reveal', { path: r.path });
      else if (c === 1) a.removeReference(r.path);
    };
    return h('div', { class: 'auto-media-item', oncontextmenu: menu },
      h('div', { class: 'row' }, icon(r.kind === 'file' ? Icons.document : Icons.folder),
        h('div', { class: 'grow' }, h('div', { class: 'name' }, fileName(r.path)), h('div', { class: 'muted small path', title: r.path }, r.path)),
        r.kind === 'missing' ? h('span', { class: 'badge danger', title: 'Not found. The Assistant skips it.' }, 'Missing') : null,
        iconButton(Icons.more, `Actions for ${fileName(r.path)}`, menu)));
  }

  // the selected tab is this window's, not the project's
  const tab = new Signal<'media' | 'reference'>('media');
  const tabs = h('div', { class: 'segmented grow', role: 'tablist', 'aria-label': 'Media panel' });
  const addButton = h('span');
  effect([tab, d.project], () => {
    const n = (d.p.assistant_folders ?? []).length;
    clear(tabs, (['media', 'reference'] as const).map((t) => h('button', { role: 'tab', 'aria-selected': String(tab.value === t), class: tab.value === t ? 'selected' : '', onclick: () => (tab.value = t) },
      t === 'media' ? 'Media' : 'Reference', t === 'reference' && n ? h('span', { class: 'badge' }, String(n)) : null)));
    clear(addButton, tab.value === 'media' ? iconButton(Icons.add, 'Add media', add) : iconButton(Icons.add, 'Share folders or files with the Assistant', () => a.pickReferences()));
    list.hidden = tab.value !== 'media';
    refList.hidden = tab.value !== 'reference';
  });
  const media = h('aside', { class: 'sidebar auto-media', 'aria-label': 'Media' }, h('div', { class: 'row' }, tabs, addButton), list, refList);
  // width and collapsed state are this window's
  const stored = `auto-media:${d.p.id}`;
  const remember = () => {
    try {
      localStorage.setItem(stored, JSON.stringify({ hidden: media.hidden, width: document.documentElement.style.getPropertyValue('--auto-media-w') }));
    } catch {
      /* only a convenience */
    }
  };
  const collapse = (hidden: boolean) => {
    media.hidden = splitter.hidden = hidden;
    el.classList.toggle('no-media', hidden);
  };
  splitter.addEventListener('pointerup', remember);
  splitter.addEventListener('keyup', remember);

  // MARK: Layout

  const status = h('div', { class: 'auto-status' }, runTab(w, true));
  effect([w.runs.live], () => (status.hidden = !w.runs.live.value));
  const main = h('main', { class: 'auto-main' }, log, status, h('div', { class: 'composer-area auto-composer' }, note, editorHost, buttons));
  const el = h('div', { class: 'auto-panes' }, media, splitter, main);
  for (const target of [media, log]) {
    target.addEventListener('dragover', (e) => e.preventDefault());
    target.addEventListener('drop', (e) => {
      e.preventDefault();
      // dropped on the Reference tab: shared with the Assistant, not added as media
      if (target === media && tab.value === 'reference') a.addReferences(droppedPaths(e));
      else d.addMedia(droppedPaths(e));
    });
  }
  try {
    const s = JSON.parse(localStorage.getItem(stored) ?? '{}');
    if (s.width) document.documentElement.style.setProperty('--auto-media-w', s.width);
    if (s.hidden) collapse(true);
  } catch {
    /* defaults */
  }
  const showReference = () => {
    if (media.hidden) {
      collapse(false);
      remember();
    }
    tab.value = 'reference';
  };
  return { el, editor, send, toggleMedia: () => (collapse(!media.hidden), remember()), showReference };
}

function name(m: MediaItem): string {
  return fileName(m.paths.absolute ?? m.paths.relative ?? m.id);
}
