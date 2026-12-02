// The scratch page's cards for one scene: the whole scene, then one card per
// part. Each card waits on its first frame, plays once when tapped, rests on
// its last frame for 0.7 s and goes back to its first. A tap while it plays
// starts it again. Under each card, a timeline lists the beats: when each
// starts, how long it lasts, what happens, and a bar for where it falls.
// While a card plays, a line moves across its timeline's bars and its
// playing row lights up. A click on a row plays the card from that row. A
// button at the page's top right hides the timelines and shows them again.
//
// Copy this file next to the scratch page and call `sceneCards` once per
// scene. The scene module must follow the shape in SKILL.md (Build): `reset`,
// `parts` of `{ name, start, run(step, tween, rest) }`, an optional `listen`, and a
// `scene-beat` event sent on the scene's root element before each beat, whose
// detail is `{ row, what }`: the beat's place among its part's beats, from 0,
// and its name.

export type Step = (ms: number) => Promise<void>;
export type Tween = (ms: number, frame: (progress: number) => void) => Promise<void>;
// A rest before an action: the player decides its length from `ms`.
export type Rest = (ms: number) => Promise<void>;
export type Part = { name: string; start: () => void; run: (step: Step, tween: Tween, rest: Rest) => Promise<void> };
type Run = (step: Step, tween: Tween, rest: Rest) => Promise<void>;
export type CardScene = { reset: () => void; parts: Part[]; listen?: () => void };
type Copy = { el: HTMLElement; scene: CardScene };

// The class that turns transitions off while a card jumps to its first frame.
const SNAP = 'kf-snap';

// The cards' and timelines' styles. Their colors come from the page's
// --text-primary, --text-secondary, --text-tertiary and --accent when it
// sets them.
const STYLE = `
.kf{cursor:pointer;position:relative;}
.kf-snap,.kf-snap *{transition:none !important;}
.tl{position:relative;list-style:none;margin:10px 0 0;padding:0;display:flex;flex-direction:column;gap:3px;font-size:12px;line-height:1.3;color:var(--text-secondary,#aaa);}
.tl li{display:grid;grid-template-columns:3.6em 3.6em 15em 1fr;gap:8px;align-items:center;border-radius:4px;transition:background .2s,color .2s;}
.tl .t,.tl .d{font-family:ui-monospace,monospace;font-variant-numeric:tabular-nums;text-align:right;}
.tl .t,.tl .total{color:var(--text-tertiary,#777);}
.tl .bar{position:relative;height:6px;border-radius:3px;background:rgba(127,127,127,.15);}
.tl .bar::after{content:'';position:absolute;top:0;bottom:0;left:var(--at);width:var(--for);min-width:2px;border-radius:3px;background:var(--accent,#e0457b);}
.tl li:not(.total){cursor:pointer;}
.tl li:not(.total):hover{background:rgba(127,127,127,.08);}
.tl li.on{background:rgba(127,127,127,.15);color:var(--text-primary,#fff);}
.tl li.on .t{color:var(--text-secondary,#aaa);}
.tl-hidden .tl{visibility:hidden;}
.tl-toggle{position:fixed;top:12px;right:12px;z-index:100;font:500 12px/1 system-ui,sans-serif;padding:7px 10px;border-radius:6px;border:1px solid rgba(127,127,127,.3);background:rgba(20,20,24,.85);color:var(--text-primary,#fff);cursor:pointer;}
.kf-error{margin:8px 0 0;font-size:12px;color:#ff6b6b;}
.tl-head{position:absolute;top:0;width:2px;margin-left:-1px;border-radius:1px;background:var(--text-primary,#fff);pointer-events:none;display:none;}
.tl.playing .tl-head{display:block;}
`;

// The rejection of a card's waits once a later tap starts the card again.
class Stopped extends Error {}

// Makes `el` a copy that waits on the frame `start` draws and, on each tap,
// goes back there and runs `run` once. Each rest takes a length within 7% of
// what the scene asks, different on each play. `head` follows the run on the
// copy's timeline: `run` starts each of its rows. A click on a row of the
// timeline plays the copy from that row: the run goes through the rows before
// it at once, with transitions off, and plays on from the row's start.
//
// `fail` stops the play that runs with an error that arose outside the run,
// such as in an event listener: the run's next wait rejects with it. A play
// that fails shows the error under the copy and throws it.
const playable = (el: HTMLElement, start: () => void, run: Run, head: Playhead) => {
  let generation = 0;
  let failure: unknown;
  const snap = () => {
    el.classList.add(SNAP);
    start();
    void el.offsetHeight;
    el.classList.remove(SNAP);
  };
  snap();
  const play = async (from: number) => {
    const mine = ++generation;
    failure = undefined;
    el.parentElement!.querySelector('.kf-error')?.remove();
    // Until the run reaches the row it plays from, every wait ends at once and
    // transitions stay off.
    let row = -1;
    const skipping = () => row < from;
    const tween: Tween = (ms, frame) => {
      if (mine !== generation) return Promise.reject(new Stopped());
      if (failure !== undefined) return Promise.reject(failure);
      if (skipping()) {
        frame(1);
        return Promise.resolve();
      }
      return new Promise((resolve, reject) => {
        const begin = performance.now();
        const tick = (now: number) => {
          if (mine !== generation) return reject(new Stopped());
          if (failure !== undefined) return reject(failure);
          const progress = Math.min(1, (now - begin) / ms);
          frame(progress);
          if (progress < 1) requestAnimationFrame(tick);
          else resolve();
        };
        requestAnimationFrame(tick);
      });
    };
    const step: Step = (ms) => tween(ms, () => {});
    const rest: Rest = (ms) => step(ms * (0.93 + Math.random() * 0.14));
    snap();
    head.clear();
    if (skipping()) el.classList.add(SNAP);
    head.reached((reached) => {
      if (mine !== generation) return;
      row = reached;
      if (skipping() || !el.classList.contains(SNAP)) return;
      void el.offsetHeight;
      el.classList.remove(SNAP);
    });
    try {
      await run(step, tween, rest);
      head.end();
      await step(700);
      snap();
      head.clear();
    } catch (error) {
      if (error instanceof Stopped) return;
      const shown = document.createElement('p');
      shown.className = 'kf-error';
      shown.textContent = String(error);
      el.after(shown);
      throw error;
    }
  };
  el.addEventListener('click', () => play(0));
  head.pick(play);
  return {
    fail(error: unknown) {
      failure ??= error;
    },
  };
};

type Beat = { what: string; at: number; ms: number };
type BeatEvent = { row: number; what: string };
type Timeline = { beats: Beat[]; end: number };

// Runs a scene in a hidden copy on a clock that jumps from one wait's end to
// the next, so the run takes no real time, and records its beats. Waits that
// run side by side overlap as they do when the scene plays. Each rest takes
// the length the scene asks, the middle of what a play gives it.
//
// After each jump, the loop lets every promise continuation run before it
// looks at the waits again: a task, such as a zero timeout, starts only once
// no microtask is queued. The scene then has either asked for its next wait,
// finished, or awaited something other than a wait, which the scene shape
// forbids and the loop reports.
const timelineOf = async (make: (slot: HTMLElement) => Copy, start: (scene: CardScene) => void, run: (scene: CardScene, step: Step, tween: Tween, rest: Rest) => Promise<void>): Promise<Timeline> => {
  const slot = document.createElement('div');
  slot.style.cssText = 'position:absolute;left:-10000px;top:0;visibility:hidden;';
  document.body.append(slot);
  const { el, scene } = make(slot);
  el.classList.add(SNAP);
  let now = 0;
  const timers: { at: number; done: () => void }[] = [];
  const wait = (ms: number, done: () => void) => new Promise<void>((resolve) => timers.push({ at: now + ms, done: () => { done(); resolve(); } }));
  const step: Step = (ms) => wait(ms, () => {});
  const tween: Tween = (ms, frame) => {
    frame(0);
    return wait(ms, () => frame(1));
  };
  const beats: Beat[] = [];
  // A beat numbered out of order stops the measurement: a listener's error
  // never reaches the scene's run, so the loop below throws it.
  let misnumbered: Error | undefined;
  el.addEventListener('scene-beat', (e) => {
    const { row, what } = (e as CustomEvent<BeatEvent>).detail;
    if (row !== beats.length) misnumbered ??= new Error(`The scene numbered its beat "${what}" ${row}, after ${beats.length} beats.`);
    beats.push({ what, at: now, ms: 0 });
  });
  start(scene);
  // The run's outcome once it settles: done, or the error it threw. The loop
  // below reads it to stop, and `running` resolves to it.
  type Outcome = { error?: unknown };
  let outcome: Outcome | undefined;
  const running: Promise<Outcome> = run(scene, step, tween, step).then(
    () => (outcome = {}),
    (error) => (outcome = { error }),
  );
  const drained = () => new Promise((resolve) => setTimeout(resolve, 0));
  try {
    await drained();
    while (!outcome && !misnumbered) {
      if (!timers.length) throw new Error('A scene awaited something other than step, tween or rest, so its timeline cannot be measured.');
      timers.sort((a, b) => a.at - b.at);
      const next = timers.shift()!;
      now = next.at;
      next.done();
      await drained();
    }
    if (misnumbered) throw misnumbered;
    const settled = await running;
    if ('error' in settled) throw settled.error;
  } finally {
    scene.reset();
    slot.remove();
  }
  beats.forEach((b, n) => (b.ms = (beats[n + 1]?.at ?? now) - b.at));
  return { beats, end: now };
};

// A timeline's playhead while its copy plays: a line that moves across the
// bars, and a highlight on the row that plays. `at` starts a row, `end` puts
// the line at the end, and `clear` hides both. `reached` sets what runs each
// time a row starts, and `pick` what runs when the person clicks a row; both
// get the row's index.
type Playhead = {
  at: (row: number) => void;
  end: () => void;
  clear: () => void;
  reached: (then: (row: number) => void) => void;
  pick: (then: (row: number) => void) => void;
};

// Lists a timeline's beats after `after`, and returns its playhead.
const seconds = (ms: number) => `${(ms / 1000).toFixed(2)}s`;
const drawTimeline = (after: HTMLElement, { beats, end }: Timeline): Playhead => {
  const list = document.createElement('ol');
  list.className = 'tl';
  for (const b of beats) {
    const row = document.createElement('li');
    row.innerHTML = `<span class="t">${seconds(b.at)}</span><span class="d">${seconds(b.ms)}</span><span class="w"></span><span class="bar"></span>`;
    row.querySelector<HTMLElement>('.w')!.textContent = b.what;
    const bar = row.querySelector<HTMLElement>('.bar')!;
    bar.style.setProperty('--at', `${(100 * b.at) / end}%`);
    bar.style.setProperty('--for', `${(100 * b.ms) / end}%`);
    list.append(row);
  }
  const total = document.createElement('li');
  total.className = 'total';
  total.innerHTML = `<span class="t">${seconds(end)}</span><span class="d"></span><span>End</span>`;
  list.append(total);
  const line = document.createElement('div');
  line.className = 'tl-head';
  list.append(line);
  after.after(list);

  const rows = [...list.querySelectorAll<HTMLElement>('li:not(.total)')];
  // The line moves along the row that plays at the timeline's pace, from the
  // moment the row starts, and waits at the row's end if the play runs late,
  // so it never runs ahead of the scene.
  let k = -1;
  let since = 0;
  let frame = 0;
  const place = (ms: number) => {
    const bar = rows[0].querySelector<HTMLElement>('.bar')!;
    const last = rows[rows.length - 1];
    line.style.left = `${bar.offsetLeft + (bar.offsetWidth * ms) / end}px`;
    line.style.height = `${last.offsetTop + last.offsetHeight}px`;
  };
  const tick = (now: number) => {
    place(beats[k].at + Math.min(beats[k].ms, now - since));
    frame = requestAnimationFrame(tick);
  };
  const light = (on: number) => rows.forEach((row, n) => row.classList.toggle('on', n === on));
  let onReach = (_row: number) => {};
  return {
    reached(then) {
      onReach = then;
    },
    pick(then) {
      rows.forEach((row, n) => row.addEventListener('click', () => then(n)));
    },
    at(row) {
      // The timeline measured the same run, so a play that reaches a row it
      // lacks does not play the same way each time.
      if (row < 0 || row >= beats.length) throw new Error(`The play reached row ${row + 1} of a timeline that measured ${beats.length}.`);
      k = row;
      since = performance.now();
      onReach(row);
      light(k);
      list.classList.add('playing');
      cancelAnimationFrame(frame);
      frame = requestAnimationFrame(tick);
    },
    end() {
      cancelAnimationFrame(frame);
      light(-1);
      place(end);
    },
    clear() {
      cancelAnimationFrame(frame);
      k = -1;
      light(-1);
      list.classList.remove('playing');
    },
  };
};

// Fills `whole` with the whole scene and `grid` with one card per part.
// `make` puts a fresh copy of the scene in a slot and returns it.
export async function sceneCards(whole: HTMLElement, grid: HTMLElement, make: (slot: HTMLElement) => Copy) {
  if (!document.getElementById('scene-cards-style')) {
    const style = document.createElement('style');
    style.id = 'scene-cards-style';
    style.textContent = STYLE;
    document.head.append(style);
    // A button that hides every timeline and shows it again. A hidden
    // timeline keeps its space, so nothing on the page moves.
    const toggle = document.createElement('button');
    toggle.className = 'tl-toggle';
    let hidden = false;
    const show = (hide: boolean) => {
      hidden = hide;
      document.body.classList.toggle('tl-hidden', hide);
      toggle.textContent = hide ? 'Show timelines' : 'Hide timelines';
    };
    show(false);
    // Each click sets the state the button's label offers.
    toggle.addEventListener('click', () => show(!hidden));
    document.body.append(toggle);
  }
  const all = make(whole);
  const parts: Beat[] = [];
  for (const k of all.scene.parts.keys()) {
    const card = document.createElement('div');
    card.innerHTML = `<p class="cap"><b>${k + 1}</b></p><div class="kf"></div>`;
    card.querySelector('.cap')!.append(all.scene.parts[k].name);
    grid.append(card);
    const one = make(card.querySelector<HTMLElement>('.kf')!);
    const startPart = (scene: CardScene) => { scene.reset(); scene.parts[k].start(); };
    const runPart = async (scene: CardScene, step: Step, tween: Tween, rest: Rest) => {
      scene.listen?.();
      await scene.parts[k].run(step, tween, rest);
    };
    const timeline = await timelineOf(make, startPart, runPart);
    const head = drawTimeline(one.el.parentElement!, timeline);
    const player = playable(one.el, () => startPart(one.scene), (step, tween, rest) => runPart(one.scene, step, tween, rest), head);
    // Each beat the scene names starts its row of the part's timeline. A beat
    // the timeline lacks stops the play.
    one.el.addEventListener('scene-beat', (e) => {
      try {
        head.at((e as CustomEvent<BeatEvent>).detail.row);
      } catch (error) {
        player.fail(error);
      }
    });
    const last = parts[parts.length - 1];
    parts.push({ what: all.scene.parts[k].name, at: last ? last.at + last.ms : 0, ms: timeline.end });
  }
  const last = parts[parts.length - 1];
  const head = drawTimeline(whole, { beats: parts, end: last ? last.at + last.ms : 0 });
  // The whole scene's timeline lists its parts, so each part moves it on.
  playable(all.el, all.scene.reset, async (step, tween, rest) => {
    all.scene.listen?.();
    for (const [row, part] of all.scene.parts.entries()) {
      head.at(row);
      await part.run(step, tween, rest);
    }
  }, head);
}
