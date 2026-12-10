// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { play } from "./intro";

const HELD_CAP_MS = 6000;

const MARKUP = `
  <div id="boot" class="boot">
    <div class="bstage">
      <canvas class="bfx"></canvas>
      <div class="bmid">
        <svg class="bmark" viewBox="0 0 100 100">
          <g class="bl br" style="--i:0"><rect width="10" height="10"/></g>
          <path class="bl" style="--i:1" d="M0 0h10v10H0z"/>
        </svg>
      </div>
    </div>
  </div>`;

let unstub: Array<() => void> = [];

beforeEach(() => {
  vi.useFakeTimers();
  document.body.innerHTML = MARKUP;
  unstub = [];
  const swap = (host: object, name: string, value: unknown) => {
    const had = name in host;
    const before = (host as Record<string, unknown>)[name];
    Object.defineProperty(host, name, { value, configurable: true, writable: true });
    unstub.push(() => {
      if (had) Object.defineProperty(host, name, { value: before, configurable: true, writable: true });
      else delete (host as Record<string, unknown>)[name];
    });
  };
  // A window that is not painting never answers a frame, so the choreography
  // never starts and no animation ever finishes.
  swap(globalThis, "requestAnimationFrame", () => 1);
  swap(globalThis, "cancelAnimationFrame", () => {});
  swap(globalThis, "matchMedia", () => ({ matches: false, addEventListener() {}, removeEventListener() {} }));
  swap(HTMLCanvasElement.prototype, "getContext", () => new Proxy({}, { get: () => () => {} }));
  swap(Element.prototype, "animate", function (this: Element) {
    return { effect: { target: this }, finished: new Promise(() => {}), cancel() {}, finish() {} };
  });
  swap(SVGElement.prototype, "getBBox", () => ({ x: 0, y: 0, width: 10, height: 10 }));
});

afterEach(() => {
  for (const undo of unstub.reverse()) undo();
  vi.useRealTimers();
  document.body.innerHTML = "";
});

it("releases the boot screen when a frame never arrives", async () => {
  const intro = play(document.getElementById("boot"));
  let released = false;
  void intro.held.then(() => (released = true));

  await vi.advanceTimersByTimeAsync(HELD_CAP_MS - 1);
  expect(released, "the wordmark must hold while the intro is still playing").toBe(false);

  await vi.advanceTimersByTimeAsync(1);
  expect(released, "a window that never paints must not stay behind the wordmark").toBe(true);
});

it("settles the wordmark, not merely the promise, when the cap fires", async () => {
  const boot = document.getElementById("boot")!;
  const intro = play(boot);
  await vi.advanceTimersByTimeAsync(HELD_CAP_MS);
  for (const el of boot.querySelectorAll<SVGElement>(".bl")) {
    expect(el.style.opacity, "the cap must write the letters' settled state").toBe("1");
  }

  let gone = false;
  void intro.leave().then(() => (gone = true));
  await vi.advanceTimersByTimeAsync(2000);
  expect(gone).toBe(true);
});
