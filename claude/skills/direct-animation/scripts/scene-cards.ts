// The scratch page's cards for one scene: the whole scene, then one card per
// part. Each card waits on its first frame, plays once when tapped, rests on
// its last frame for 0.7 s and goes back to its first. A tap while it plays
// starts it again. Under each card, a timeline lists the beats: when each
// starts, how long it lasts, what happens, and a bar for where it falls.
//
// Copy this file next to the scratch page and call `sceneCards` once per
// scene. The scene module must follow the shape in SKILL.md (Build): `reset`,
// `parts` of `{ name, start, run(step, tween, rest) }`, an optional `listen`, and a
// `scene-beat` event with the beat's name, sent on the scene's root element
// before each beat.

export type Step = (ms: number) => Promise<void>;
export type Tween = (ms: number, frame: (progress: number) => void) => Promise<void>;
// A rest before an action: the player decides its length from `ms`.
export type Rest = (ms: number) => Promise<void>;
export type Part = { name: string; start: () => void; run: (step: Step, tween: Tween, rest: Rest) => Promise<void> };
type Run = (step: Step, tween: Tween, rest: Rest) => Promise<void>;
export type CardScene = { reset: () => void; parts: Part[]; listen?: () => void };
type Copy = { el: HTMLElement; scene: CardScene };

// The class that turns transitions off while a card jumps to its first frame.
// The page's style gives it: .kf-snap, .kf-snap * { transition: none !important; }
const SNAP = 'kf-snap';

// The rejection of a card's waits once a later tap starts the card again.
class Stopped extends Error {}

// Makes `el` a copy that waits on the frame `start` draws and, on each tap,
// goes back there and runs `run` once. Each rest takes a length within 7% of
// what the scene asks, different on each play.
const playable = (el: HTMLElement, start: () => void, run: Run) => {
  let generation = 0;
  const tween: Tween = (ms, frame) => {
    const mine = generation;
    return new Promise((resolve, reject) => {
      const begin = performance.now();
      const tick = (now: number) => {
        if (mine !== generation) return reject(new Stopped());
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
  const snap = () => {
    el.classList.add(SNAP);
    start();
    void el.offsetHeight;
    el.classList.remove(SNAP);
  };
  snap();
  el.addEventListener('click', async () => {
    generation++;
    snap();
    try {
      await run(step, tween, rest);
      await step(700);
      snap();
    } catch (error) {
      if (!(error instanceof Stopped)) throw error;
    }
  });
};

type Beat = { what: string; at: number; ms: number };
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
  el.addEventListener('scene-beat', (e) => beats.push({ what: (e as CustomEvent<string>).detail, at: now, ms: 0 }));
  start(scene);
  // The run's outcome once it settles: done, or the error it threw.
  let outcome: { error?: unknown } | undefined;
  const running = run(scene, step, tween, step).then(
    () => { outcome = {}; },
    (error) => { outcome = { error }; },
  );
  const drained = () => new Promise((resolve) => setTimeout(resolve, 0));
  try {
    await drained();
    while (!outcome) {
      if (!timers.length) throw new Error('A scene awaited something other than step, tween or rest, so its timeline cannot be measured.');
      timers.sort((a, b) => a.at - b.at);
      const next = timers.shift()!;
      now = next.at;
      next.done();
      await drained();
    }
    await running;
    if ('error' in outcome) throw outcome.error;
  } finally {
    scene.reset();
    slot.remove();
  }
  beats.forEach((b, n) => (b.ms = (beats[n + 1]?.at ?? now) - b.at));
  return { beats, end: now };
};

// Lists a timeline's beats after `after`. The page's style lays out .tl.
const seconds = (ms: number) => `${(ms / 1000).toFixed(2)}s`;
const drawTimeline = (after: HTMLElement, { beats, end }: Timeline) => {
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
  after.after(list);
};

// Fills `whole` with the whole scene and `grid` with one card per part.
// `make` puts a fresh copy of the scene in a slot and returns it.
export async function sceneCards(whole: HTMLElement, grid: HTMLElement, make: (slot: HTMLElement) => Copy) {
  const all = make(whole);
  const runAll = async (scene: CardScene, step: Step, tween: Tween, rest: Rest) => {
    scene.listen?.();
    for (const part of scene.parts) await part.run(step, tween, rest);
  };
  playable(all.el, all.scene.reset, (step, tween, rest) => runAll(all.scene, step, tween, rest));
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
    playable(one.el, () => startPart(one.scene), (step, tween, rest) => runPart(one.scene, step, tween, rest));
    const timeline = await timelineOf(make, startPart, runPart);
    drawTimeline(one.el.parentElement!, timeline);
    const last = parts[parts.length - 1];
    parts.push({ what: all.scene.parts[k].name, at: last ? last.at + last.ms : 0, ms: timeline.end });
  }
  const last = parts[parts.length - 1];
  drawTimeline(whole, { beats: parts, end: last ? last.at + last.ms : 0 });
}
