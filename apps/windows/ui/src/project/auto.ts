// Auto mode (FEAT-sweet-meadow-T9FK): runs the assistant turns, checks and runs the core's `auto.*`
// operations ask for. The flow itself is the core's (crates/video-studio-core/src/auto).

import { core, on, errorText } from '../bridge';
import { Signal } from '../store';
import { detect, provider, checkCodex } from '../app-state';
import { toast } from '../dialogs';
import type { ProjectWindow } from './window';
import type { AutoTurn } from './assistant';
import type { AutoCard, AutoChoice, AutoFlow, AutoStart, Project, Report } from '../types';

interface Check {
  next: 'wait' | 'fix' | 'blocked' | 'start' | 'launch';
  cards: AutoCard[];
  resolved: AutoCard[];
  fix?: AutoTurn;
  start?: AutoStart;
  report: Report;
}

/** What the operations may change; everything else in the project is left as it is now. */
const FIELDS = ['prompt', 'auto', 'spec', 'intent', 'brand', 'output_configs', 'run_configs'] as const;

export class AutoMode {
  on = new Signal(false);
  /** The last validation's outcome: Critical cards and the Start card. */
  check = new Signal<Check | null>(null);
  resolved: AutoCard[] = [];
  checking = new Signal(false);
  /** Messages written during a run; sent when it ends. */
  queued = new Signal<string[]>([]);
  /** Another window has this project's Auto flow. */
  busyElsewhere = new Signal(false);
  private flow: AutoFlow = {};
  private chain: Promise<unknown> = Promise.resolve();
  private owner = `w${Date.now().toString(36)}${Math.random().toString(36).slice(2, 8)}`;

  constructor(private w: ProjectWindow) {
    w.assistant.onAutoTurn = (file, ok) => this.turnFinished(file, ok);
    w.assistant.onAnswered = (answers) => this.op('answered', { answers });
    w.assistant.onResendAuto = (text) => this.send(text);
    w.runs.onEnded = () => this.runEnded();
    window.addEventListener('focus', () => this.recheck());
    window.addEventListener('pagehide', () => this.release());
    on('settings_changed', () => this.recheck());
  }

  private get d() {
    return this.w.doc;
  }

  /** The project was loaded or its mode changed. */
  async sync() {
    const auto = this.d.p.mode === 'auto';
    if (auto === this.on.value) return;
    this.on.value = auto;
    if (!auto) return;
    const a = this.w.assistant;
    const id = this.d.p.auto?.session;
    if (id && a.sessions.value.some((s) => s.id === id)) a.current.value = id;
    else {
      a.newSession();
      this.d.update((p) => (p.auto = { ...p.auto, session: a.current.value }), { outputs: false });
    }
    if (await this.claim()) this.validate();
  }

  setMode(mode: 'auto' | 'expert') {
    if ((this.d.p.mode ?? 'expert') !== mode) this.d.update((p) => (p.mode = mode), { outputs: false });
  }

  private async claim(): Promise<boolean> {
    const mine = await core<boolean>('auto.claim', { project_id: this.d.p.id, owner: this.owner }).catch(() => true);
    if (this.busyElsewhere.value === mine) this.busyElsewhere.value = !mine;
    return mine;
  }

  release(): Promise<unknown> {
    return core('auto.release', { project_id: this.d.p.id, owner: this.owner }).catch(() => {});
  }

  /** One core operation. They run one after another, each on the flow the last one left. */
  private op<T = any>(name: string, args: Record<string, unknown> = {}): Promise<T> {
    const run = async (): Promise<T> => {
      const before = structuredClone(this.d.p);
      const choice = this.flow.choice;
      const r = await core<{ project: Project; flow: AutoFlow; result: T }>(`auto.${name}`, { project: before, flow: this.flow, path: this.d.path.value, ...args });
      // a choice made on the Start card meanwhile wins
      this.flow = this.flow.choice === choice ? r.flow : { ...r.flow, choice: this.flow.choice };
      this.apply(before, r.project);
      return r.result;
    };
    const p = this.chain.then(run, run);
    this.chain = p.catch(() => {});
    return p;
  }

  private apply(before: Project, after: Project) {
    const changed = (a: unknown, b: unknown) => JSON.stringify(a ?? null) !== JSON.stringify(b ?? null);
    const fields = FIELDS.filter((f) => changed(before[f], after[f]));
    const removed = before.media.filter((m) => !after.media.some((x) => x.id === m.id)).map((m) => m.id);
    if (!fields.length && !removed.length) return;
    this.d.update((p) => {
      for (const f of fields) (p as any)[f] = after[f];
      p.media = p.media.filter((m) => !removed.includes(m.id));
    });
    if (fields.includes('spec')) this.w.editor.setText(after.spec);
  }

  private fail(e: unknown) {
    toast(errorText(e), 'error');
  }

  // MARK: Conversation

  async send(text: string) {
    if (this.w.assistant.running.value || !(await this.claim())) return;
    if (this.w.runs.running) {
      this.queued.update((q) => q.push(text));
      return;
    }
    try {
      const turn = await this.op<AutoTurn>('send', { text });
      this.resolved = [];
      this.check.value = null;
      await this.w.assistant.send(text, { auto: turn });
      // what only the user can fix shows along with the Assistant's first questions
      if (this.w.assistant.running.value) this.validate();
    } catch (e) {
      this.fail(e);
    }
  }

  private async turnFinished(file: string | null, ok: boolean) {
    try {
      const w = await this.op<{ sections: string[]; round?: { at: string; summary: string }; fixed?: string[] }>('turn_finished', { file, ok });
      const a = this.w.assistant;
      if (w.round) a.push({ role: 'auto', text: w.round.summary, auto: { fixed: w.fixed ?? [], round: w.round.at } });
      else if (w.sections.length) a.push({ role: 'auto', text: 'Spec updated', auto: { sections: w.sections } });
      a.persist();
      // a turn that failed or was stopped isn't followed by another one on its own
      await this.validate(!ok);
    } catch (e) {
      this.fail(e);
    }
  }

  async undo(at: string): Promise<boolean> {
    const done = await this.op<boolean>('undo', { at }).catch(() => false);
    if (done) this.validate();
    return done;
  }

  setPrompt(prompt: string) {
    this.d.update((p) => (p.prompt = prompt), { outputs: false });
    this.w.assistant.push({ role: 'note', text: 'Prompt updated' });
    this.w.assistant.persist();
  }

  // MARK: Validation

  /** Validates and does what comes next. With `cardsOnly` only the cards are refreshed. */
  async validate(cardsOnly = false) {
    if (!this.on.value || this.busyElsewhere.value || this.w.runs.running) return;
    this.checking.value = true;
    try {
      const turnRunning = cardsOnly || this.w.assistant.running.value;
      const c = await this.op<Check>('check', { ...this.d.machine(), turn_running: turnRunning });
      this.resolved = [...this.resolved.filter((r) => !c.cards.some((x) => x.id === r.id) && !c.resolved.some((x) => x.id === r.id)), ...c.resolved];
      this.check.value = c;
      if (c.next === 'fix' && c.fix) await this.w.assistant.send(c.fix.prompt, { auto: c.fix, silent: true });
      else if (c.next === 'launch') await this.start();
    } catch (e) {
      this.fail(e);
    } finally {
      this.checking.value = false;
    }
  }

  /** The user may have fixed a Critical issue outside the conversation. */
  async recheck() {
    if (!this.on.value) return;
    const wasBusy = this.busyElsewhere.value;
    if (!(await this.claim())) return;
    if (!wasBusy && !this.check.value?.cards.length) return;
    if (provider() === 'codex') await checkCodex();
    await detect(true).catch(() => {});
    await this.d.resolveMedia(false);
    await this.validate();
  }

  choose(change: AutoChoice) {
    this.flow = { ...this.flow, choice: { ...this.flow.choice, ...change } };
    this.validate();
  }

  // MARK: Runs

  async start() {
    const report = this.check.value?.report;
    if (this.w.runs.running || !report || !(await this.claim())) return;
    try {
      const r = await this.op<{ update?: AutoTurn; launch?: { run_config: string; revise?: { previous_run: string; feedback: string } | null } }>('start');
      if (r.update) {
        await this.w.assistant.send(r.update.prompt, { auto: r.update, silent: true });
        return;
      }
      if (!r.launch) return;
      this.d.runConfig.value = r.launch.run_config;
      const rc = this.d.currentRunConfig()!;
      await this.w.runs.launch('production', rc.production_model, report, r.launch.revise ?? undefined, {}, undefined, rc.codex_production_model, true);
      const live = this.w.runs.live.value;
      if (!live) return;
      this.check.value = null;
      this.resolved = [];
      this.w.assistant.push({ role: 'auto', text: 'Run', auto: { run: live.runId } });
      this.w.assistant.persist();
    } catch (e) {
      this.fail(e);
    }
  }

  /** Try again after a failed run: the same choices, validated once more. */
  async retry() {
    await this.validate();
    if (this.check.value?.next === 'start') await this.start();
  }

  private runEnded() {
    const text = this.queued.value.join('\n\n');
    this.queued.value = [];
    if (this.on.value && text) this.send(text);
  }
}
