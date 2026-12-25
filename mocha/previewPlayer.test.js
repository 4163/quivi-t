import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import vm from 'node:vm';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const projectRoot = path.resolve(__dirname, '..');
const PLAYER_PATH = path.join(
  projectRoot,
  'src-tauri',
  'src',
  'platform',
  'previews',
  'windows',
  'preview_player.js'
);
const PLAYER_SOURCE = fs.readFileSync(PLAYER_PATH, 'utf-8');
const PLAYER_SCRIPT = new vm.Script(PLAYER_SOURCE, { filename: 'preview_player.js' });

function createClassList(initial = []) {
  const classes = new Set(initial);
  return {
    add(...names) {
      for (const name of names) classes.add(name);
    },
    remove(...names) {
      for (const name of names) classes.delete(name);
    },
    contains(name) {
      return classes.has(name);
    },
    values() {
      return Array.from(classes);
    },
  };
}

function createStyleDeclaration() {
  const props = new Map();
  return {
    setProperty(name, value) {
      props.set(name.toLowerCase(), String(value).trim());
    },
    getPropertyValue(name) {
      return props.get(name.toLowerCase()) || '';
    },
    removeProperty(name) {
      props.delete(name.toLowerCase());
    },
    set cssText(raw) {
      props.clear();
      if (!raw) return;
      for (const decl of String(raw).split(';')) {
        const colon = decl.indexOf(':');
        if (colon === -1) continue;
        const prop = decl.slice(0, colon).trim().toLowerCase();
        const value = decl.slice(colon + 1).trim();
        if (prop && value) props.set(prop, value);
      }
    },
    get cssText() {
      return Array.from(props.entries())
        .map(([k, v]) => `${k}: ${v}`)
        .join('; ');
    },
  };
}

function createEventTarget() {
  const listeners = new Map();
  return {
    addEventListener(type, listener, options) {
      if (!listeners.has(type)) listeners.set(type, []);
      listeners.get(type).push({ listener, options });
    },
    dispatch(type, event = {}) {
      const list = listeners.get(type) || [];
      for (const { listener } of list) listener(event);
    },
    getListeners(type) {
      return listeners.get(type) || [];
    },
  };
}

function parseAttributes(attrText) {
  const attrs = new Map();
  const re = /([a-zA-Z_:][\w:.-]*)\s*=\s*(?:"([^"]*)"|'([^']*)')/g;
  let match;
  while ((match = re.exec(attrText)) !== null) {
    attrs.set(match[1].toLowerCase(), match[2] ?? match[3] ?? '');
  }
  return attrs;
}

class MockDOMParser {
  parseFromString(text) {
    const trimmed = String(text || '').replace(/<!--[\s\S]*?-->/g, '').trim();
    const tagMatch = trimmed.match(/^<\??\s*([a-zA-Z_][\w:-]*)([\s\S]*?)\/?>/);
    if (!tagMatch) {
      return {
        documentElement: {
          localName: 'parsererror',
          namespaceURI: 'http://www.mozilla.org/newlayout/xml/parsererror.xml',
          getAttribute: () => null,
        },
      };
    }
    const rawName = tagMatch[1];
    const localName = rawName.includes(':') ? rawName.split(':')[1] : rawName;
    const attrs = parseAttributes(tagMatch[2]);
    const namespaceURI = attrs.has('xmlns')
      ? attrs.get('xmlns')
      : localName === 'svg'
        ? 'http://www.w3.org/2000/svg'
        : 'http://www.w3.org/1999/xhtml';
    return {
      documentElement: {
        localName,
        namespaceURI,
        getAttribute(name) {
          return attrs.get(String(name).toLowerCase()) ?? null;
        },
      },
    };
  }
}

class MockCSSStyleSheet {
  constructor() {
    this.cssRules = [];
  }
  replaceSync() {
    this.cssRules = [{ style: createStyleDeclaration() }];
  }
}

async function flushMicrotasks(rounds = 8) {
  for (let i = 0; i < rounds; i++) {
    await new Promise((resolve) => setImmediate(resolve));
  }
}

function createHarness(options = {}) {
  const mediaLoads = [];
  const rafQueue = new Map();
  const cancelledRafs = [];
  let nextRafId = 1;
  let now = options.startTime ?? 1000;

  let imageSrc = '';
  const image = {
    classList: createClassList(['hidden']),
    style: createStyleDeclaration(),
    onload: null,
    onerror: null,
    removeAttribute(name) {
      if (name === 'src') imageSrc = '';
    },
    get src() {
      return imageSrc;
    },
    set src(value) {
      imageSrc = value;
      mediaLoads.push({ via: 'img.src', url: value });
    },
  };

  const drawCalls = [];
  const clearCalls = [];
  const context2d = {
    clearRect(x, y, w, h) {
      clearCalls.push({ x, y, w, h });
    },
    drawImage(frame, x, y, w, h) {
      drawCalls.push({ frame, x, y, w, h });
    },
  };

  const canvas = {
    width: 0,
    height: 0,
    classList: createClassList(['hidden']),
    getContext(kind, ctxOpts) {
      if (kind !== '2d') return null;
      canvas.lastContextOptions = ctxOpts;
      return options.canvasContext === null ? null : context2d;
    },
  };

  const statusEl = {
    textContent: '',
    classList: createClassList([]),
  };

  const documentEvents = createEventTarget();
  const document = {
    hidden: Boolean(options.hidden),
    getElementById(id) {
      if (id === 'image') return image;
      if (id === 'animation') return canvas;
      if (id === 'status') return statusEl;
      return null;
    },
    addEventListener: documentEvents.addEventListener,
    dispatch: documentEvents.dispatch,
    getListeners: documentEvents.getListeners,
  };

  const windowEvents = createEventTarget();
  const windowObj = {
    location: { search: options.search ?? '' },
    addEventListener: windowEvents.addEventListener,
    dispatch: windowEvents.dispatch,
    getListeners: windowEvents.getListeners,
  };

  const createdBlobs = [];
  const createdBlobUrls = [];
  const revokedBlobUrls = [];
  const urlMock = {
    createObjectURL(blob) {
      const id = `blob:mock/${createdBlobUrls.length + 1}`;
      createdBlobs.push({ id, blob });
      createdBlobUrls.push(id);
      return id;
    },
    revokeObjectURL(url) {
      revokedBlobUrls.push(url);
    },
  };

  const fetchMock = async (url) => {
    mediaLoads.push({ via: 'fetch', url });
    if (options.fetchImpl) return options.fetchImpl(url);
    const contentType = options.contentType ?? 'image/png';
    const bodyText = options.bodyText ?? '';
    return {
      ok: options.ok ?? true,
      headers: {
        get(name) {
          return String(name).toLowerCase() === 'content-type' ? contentType : null;
        },
      },
      async text() {
        return bodyText;
      },
      async arrayBuffer() {
        return options.bodyBuffer ?? new ArrayBuffer(8);
      },
    };
  };

  const sandbox = {
    document,
    window: windowObj,
    fetch: fetchMock,
    Blob,
    URLSearchParams,
    DOMParser: MockDOMParser,
    CSSStyleSheet: MockCSSStyleSheet,
    URL: urlMock,
    performance: {
      now() {
        return now;
      },
    },
    requestAnimationFrame(cb) {
      const id = nextRafId++;
      rafQueue.set(id, cb);
      return id;
    },
    cancelAnimationFrame(id) {
      cancelledRafs.push(id);
      rafQueue.delete(id);
    },
    ImageDecoder: options.ImageDecoder,
  };

  const context = vm.createContext(sandbox);
  PLAYER_SCRIPT.runInContext(context);

  return {
    image,
    canvas,
    statusEl,
    document,
    window: windowObj,
    mediaLoads,
    drawCalls,
    clearCalls,
    rafQueue,
    cancelledRafs,
    createdBlobs,
    createdBlobUrls,
    revokedBlobUrls,
    setNow(value) {
      now = value;
    },
    async runNextRaf(timestamp) {
      const first = rafQueue.entries().next();
      if (first.done) return false;
      const [id, cb] = first.value;
      rafQueue.delete(id);
      await cb(timestamp);
      await flushMicrotasks(4);
      return true;
    },
  };
}

function createMockImageDecoder({
  supported = true,
  tracks = [],
  frames = [],
  decodeErrorAt = null,
  decodeError = new Error('Decode failed'),
} = {}) {
  const instances = [];
  const defaultTracks = tracks.length > 0
    ? tracks
    : [{ animated: frames.length > 1, selected: true, frameCount: frames.length, repetitionCount: Infinity }];

  class MockImageDecoder {
    constructor(init) {
      this.init = init;
      this.closed = false;
      this.decodeCalls = [];
      this.closedFrames = [];
      this.completed = Promise.resolve();
      const trackList = defaultTracks.map((t) => {
        const entry = {
          animated: Boolean(t.animated),
          frameCount: t.frameCount,
          repetitionCount: t.repetitionCount,
          _selected: Boolean(t.selected),
        };
        Object.defineProperty(entry, 'selected', {
          enumerable: true,
          get() {
            return entry._selected;
          },
          set(value) {
            if (value) {
              for (const other of trackList) other._selected = false;
            }
            entry._selected = Boolean(value);
          },
        });
        return entry;
      });
      this.tracks = {
        ready: Promise.resolve(),
        [Symbol.iterator]() {
          return trackList[Symbol.iterator]();
        },
        get selectedTrack() {
          return trackList.find((t) => t.selected) || trackList[0] || null;
        },
      };
      this.trackList = trackList;
      instances.push(this);
    }

    async decode({ frameIndex }) {
      this.decodeCalls.push(frameIndex);
      if (decodeErrorAt !== null && frameIndex === decodeErrorAt) {
        throw decodeError;
      }
      const spec = frames[frameIndex] || frames[0] || { displayWidth: 100, displayHeight: 100, duration: 100000 };
      const frame = {
        displayWidth: spec.displayWidth,
        displayHeight: spec.displayHeight,
        duration: spec.duration,
        close: () => {
          this.closedFrames.push(frameIndex);
        },
      };
      return { image: frame };
    }

    close() {
      this.closed = true;
    }

    static async isTypeSupported() {
      return supported;
    }
  }

  return { MockImageDecoder, instances };
}

describe('preview_player.js (classic script)', () => {
  it('loads cleanly as a classic non-module script in Node vm and exposes warm entrypoints', async () => {
    const harness = createHarness({
      search: '?v=1&animated=0&kind=raster',
    });
    await flushMicrotasks();

    assert.equal(typeof harness.window.__quivitPreviewLoad, 'function');
    assert.equal(typeof harness.window.__quivitPreviewReset, 'function');
    assert.deepEqual(harness.mediaLoads, [
      { via: 'img.src', url: '/media?v=1' },
    ]);
  });

  it('registers capture-phase dragover and drop blockers', async () => {
    const harness = createHarness({
      contentType: 'image/svg+xml',
      bodyText: '<svg width="10" height="10"></svg>',
    });
    await flushMicrotasks();

    for (const type of ['dragover', 'drop']) {
      const registered = harness.document.getListeners(type);
      assert.equal(registered.length, 1);
      assert.equal(registered[0].options, true);

      let prevented = false;
      const event = {
        preventDefault() {
          prevented = true;
        },
        dataTransfer: { dropEffect: 'copy' },
      };
      harness.document.dispatch(type, event);
      assert.equal(prevented, true);
      assert.equal(event.dataTransfer.dropEffect, 'none');

      let preventedNoTransfer = false;
      harness.document.dispatch(type, {
        preventDefault() {
          preventedNoTransfer = true;
        },
      });
      assert.equal(preventedNoTransfer, true);
    }
  });

  describe('SVG dimension parsing and single-fetch Blob rendering', () => {
    const unitCases = [
      ['120px', '40px', '120px', '40px'],
      ['2.5cm', '3cm', '2.5cm', '3cm'],
      ['15mm', '20mm', '15mm', '20mm'],
      ['10q', '12Q', '10q', '12Q'],
      ['1.2in', '2IN', '1.2in', '2IN'],
      ['36pt', '72pt', '36pt', '72pt'],
      ['6pc', '8PC', '6pc', '8PC'],
      ['300', '150.5', '300px', '150.5px'],
      ['.5', '+1e2', '.5px', '+1e2px'],
    ];

    for (const [rawW, rawH, expectedW, expectedH] of unitCases) {
      it(`parses width="${rawW}" height="${rawH}"`, async () => {
        const harness = createHarness({
          contentType: 'image/svg+xml; charset=utf-8',
          bodyText: `<svg width="${rawW}" height="${rawH}"></svg>`,
        });
        await flushMicrotasks();

        assert.equal(harness.image.classList.contains('vector'), true);
        assert.equal(harness.image.style.getPropertyValue('--svg-width'), expectedW);
        assert.equal(harness.image.style.getPropertyValue('--svg-height'), expectedH);
      });
    }

    it('lets inline style override width and height attributes', async () => {
      const harness = createHarness({
        contentType: 'image/svg+xml',
        bodyText: '<svg width="100" height="200" style="width: 48pt; height: 2in"></svg>',
      });
      await flushMicrotasks();

      assert.equal(harness.image.style.getPropertyValue('--svg-width'), '48pt');
      assert.equal(harness.image.style.getPropertyValue('--svg-height'), '2in');
    });

    it('falls back to attribute when inline style sets only one dimension', async () => {
      const harness = createHarness({
        contentType: 'image/svg+xml',
        bodyText: '<svg width="100" height="200" style="width: 300px"></svg>',
      });
      await flushMicrotasks();

      assert.equal(harness.image.style.getPropertyValue('--svg-width'), '300px');
      assert.equal(harness.image.style.getPropertyValue('--svg-height'), '200px');
    });

    it('ignores non-SVG roots and non-SVG namespaces', async () => {
      const htmlHarness = createHarness({
        contentType: 'image/svg+xml',
        bodyText: '<html width="100" height="100"></html>',
      });
      await flushMicrotasks();
      assert.equal(htmlHarness.image.classList.contains('vector'), true);
      assert.equal(htmlHarness.image.style.getPropertyValue('--svg-width'), '');
      assert.equal(htmlHarness.image.style.getPropertyValue('--svg-height'), '');

      const wrongNsHarness = createHarness({
        contentType: 'image/svg+xml',
        bodyText: '<svg xmlns="http://example.com/not-svg" width="100" height="100"></svg>',
      });
      await flushMicrotasks();
      assert.equal(wrongNsHarness.image.style.getPropertyValue('--svg-width'), '');
      assert.equal(wrongNsHarness.image.style.getPropertyValue('--svg-height'), '');
    });

    it('ignores invalid length units and negative values', async () => {
      const harness = createHarness({
        contentType: 'image/svg+xml',
        bodyText: '<svg width="100%" height="-10px" style="width: auto; height: 12em"></svg>',
      });
      await flushMicrotasks();

      assert.equal(harness.image.style.getPropertyValue('--svg-width'), '');
      assert.equal(harness.image.style.getPropertyValue('--svg-height'), '');
    });

    it('fetches /media once for SVG, renders via Blob URL, and revokes on close', async () => {
      const harness = createHarness({
        search: '?v=2&animated=0&kind=svg',
        contentType: 'image/svg+xml',
        bodyText: '<svg width="64" height="64"></svg>',
      });
      await flushMicrotasks();

      const serverFetches = harness.mediaLoads.filter((entry) => entry.url.startsWith('/media'));
      assert.deepEqual(serverFetches, [{ via: 'fetch', url: '/media?v=2' }]);
      assert.equal(harness.createdBlobUrls.length, 1);
      assert.equal(harness.image.src, harness.createdBlobUrls[0]);
      assert.equal(harness.createdBlobs[0].blob.type, 'image/svg+xml');

      harness.image.onload();
      assert.equal(harness.statusEl.classList.contains('hidden'), true);
      assert.equal(harness.image.classList.contains('hidden'), false);

      harness.image.onerror();
      assert.equal(harness.statusEl.textContent, 'Unable to display this image.');
      assert.equal(harness.statusEl.classList.contains('hidden'), false);
      assert.equal(harness.image.classList.contains('hidden'), true);

      harness.window.dispatch('pagehide');
      assert.deepEqual(harness.revokedBlobUrls, [harness.createdBlobUrls[0]]);
    });
  });

  describe('animated ImageDecoder playback', () => {
    it('caps canvas dimensions by MAX_CANVAS_EDGE (4096)', async () => {
      const { MockImageDecoder, instances } = createMockImageDecoder({
        frames: [
          { displayWidth: 8192, displayHeight: 2048, duration: 50000 },
          { displayWidth: 8192, displayHeight: 2048, duration: 50000 },
        ],
      });
      const harness = createHarness({
        contentType: 'image/gif',
        ImageDecoder: MockImageDecoder,
      });
      await flushMicrotasks();

      assert.equal(harness.canvas.width, 4096);
      assert.equal(harness.canvas.height, 1024);
      assert.equal(harness.canvas.classList.contains('hidden'), false);
      assert.equal(harness.statusEl.classList.contains('hidden'), true);
      assert.equal(harness.drawCalls.length, 1);
      assert.deepEqual(instances[0].closedFrames, [0]);
    });

    it('caps canvas dimensions by MAX_CANVAS_PIXELS (16 * 1024 * 1024)', async () => {
      const exactCap = createMockImageDecoder({
        frames: [
          { displayWidth: 4096, displayHeight: 4096, duration: 50000 },
          { displayWidth: 4096, displayHeight: 4096, duration: 50000 },
        ],
      });
      const exactHarness = createHarness({
        contentType: 'image/webp',
        ImageDecoder: exactCap.MockImageDecoder,
      });
      await flushMicrotasks();
      assert.equal(exactHarness.canvas.width, 4096);
      assert.equal(exactHarness.canvas.height, 4096);

      const overCap = createMockImageDecoder({
        frames: [
          { displayWidth: 5000, displayHeight: 5000, duration: 50000 },
          { displayWidth: 5000, displayHeight: 5000, duration: 50000 },
        ],
      });
      const overHarness = createHarness({
        contentType: 'image/webp',
        ImageDecoder: overCap.MockImageDecoder,
      });
      await flushMicrotasks();
      assert.equal(overHarness.canvas.width, 4096);
      assert.equal(overHarness.canvas.height, 4096);
      assert.ok(overHarness.canvas.width * overHarness.canvas.height <= 16 * 1024 * 1024);
    });

    it('clamps frame duration to [10, 60000] ms and defaults missing duration to 100 ms', async () => {
      const { MockImageDecoder, instances } = createMockImageDecoder({
        frames: [
          { displayWidth: 32, displayHeight: 32, duration: 0 },
          { displayWidth: 32, displayHeight: 32, duration: 1000 },
          { displayWidth: 32, displayHeight: 32, duration: 120000000 },
        ],
      });
      const harness = createHarness({
        contentType: 'image/apng',
        startTime: 1000,
        ImageDecoder: MockImageDecoder,
      });
      await flushMicrotasks();

      assert.deepEqual(instances[0].decodeCalls, [0]);
      await harness.runNextRaf(1099);
      assert.deepEqual(instances[0].decodeCalls, [0]);

      await harness.runNextRaf(1100);
      assert.deepEqual(instances[0].decodeCalls, [0, 1]);
      await harness.runNextRaf(1109);
      assert.deepEqual(instances[0].decodeCalls, [0, 1]);

      harness.setNow(1110);
      await harness.runNextRaf(1110);
      assert.deepEqual(instances[0].decodeCalls, [0, 1, 2]);
      await harness.runNextRaf(61109);
      assert.deepEqual(instances[0].decodeCalls, [0, 1, 2]);

      harness.setNow(61110);
      await harness.runNextRaf(61110);
      assert.deepEqual(instances[0].decodeCalls, [0, 1, 2, 0]);
    });

    it('holds the last frame for MIN_REPLAY_HOLD_MS (2000) when repetitionCount is finite', async () => {
      const { MockImageDecoder, instances } = createMockImageDecoder({
        tracks: [{ animated: true, selected: true, frameCount: 2, repetitionCount: 1 }],
        frames: [
          { displayWidth: 32, displayHeight: 32, duration: 50000 },
          { displayWidth: 32, displayHeight: 32, duration: 80000 },
        ],
      });
      const harness = createHarness({
        contentType: 'image/gif',
        startTime: 1000,
        ImageDecoder: MockImageDecoder,
      });
      await flushMicrotasks();

      harness.setNow(1050);
      await harness.runNextRaf(1050);
      assert.deepEqual(instances[0].decodeCalls, [0, 1]);

      harness.setNow(3049);
      await harness.runNextRaf(3049);
      assert.deepEqual(instances[0].decodeCalls, [0, 1]);

      harness.setNow(3050);
      await harness.runNextRaf(3050);
      assert.deepEqual(instances[0].decodeCalls, [0, 1, 0]);
    });

    it('does not add replay hold when repetitionCount is infinite', async () => {
      const { MockImageDecoder, instances } = createMockImageDecoder({
        tracks: [{ animated: true, selected: true, frameCount: 2, repetitionCount: Infinity }],
        frames: [
          { displayWidth: 32, displayHeight: 32, duration: 50000 },
          { displayWidth: 32, displayHeight: 32, duration: 80000 },
        ],
      });
      const harness = createHarness({
        contentType: 'image/gif',
        startTime: 1000,
        ImageDecoder: MockImageDecoder,
      });
      await flushMicrotasks();

      harness.setNow(1050);
      await harness.runNextRaf(1050);
      assert.deepEqual(instances[0].decodeCalls, [0, 1]);

      harness.setNow(1130);
      await harness.runNextRaf(1130);
      assert.deepEqual(instances[0].decodeCalls, [0, 1, 0]);
    });

    it('selects the animated track when multiple tracks exist', async () => {
      const { MockImageDecoder, instances } = createMockImageDecoder({
        tracks: [
          { animated: false, selected: true, frameCount: 1, repetitionCount: Infinity },
          { animated: true, selected: false, frameCount: 3, repetitionCount: Infinity },
        ],
        frames: [
          { displayWidth: 20, displayHeight: 20, duration: 40000 },
          { displayWidth: 20, displayHeight: 20, duration: 40000 },
          { displayWidth: 20, displayHeight: 20, duration: 40000 },
        ],
      });
      const harness = createHarness({
        contentType: 'image/avif',
        ImageDecoder: MockImageDecoder,
      });
      await flushMicrotasks();

      assert.equal(instances[0].trackList[1].selected, true);
      assert.equal(harness.canvas.classList.contains('hidden'), false);
    });

    it('surfaces specific readable-frames error when frameCount is 0 and closes decoder', async () => {
      const { MockImageDecoder, instances } = createMockImageDecoder({
        tracks: [{ animated: false, selected: true, frameCount: 0, repetitionCount: Infinity }],
      });
      const harness = createHarness({
        contentType: 'image/webp',
        ImageDecoder: MockImageDecoder,
      });
      await flushMicrotasks();

      assert.equal(harness.statusEl.textContent, 'Image contains no readable frames.');
      assert.equal(harness.statusEl.classList.contains('hidden'), false);
      assert.equal(instances[0].closed, true);
    });

    it('surfaces specific canvas error when 2d context is unavailable', async () => {
      const { MockImageDecoder, instances } = createMockImageDecoder({
        frames: [
          { displayWidth: 32, displayHeight: 32, duration: 50000 },
          { displayWidth: 32, displayHeight: 32, duration: 50000 },
        ],
      });
      const harness = createHarness({
        contentType: 'image/gif',
        canvasContext: null,
        ImageDecoder: MockImageDecoder,
      });
      await flushMicrotasks();

      assert.equal(harness.statusEl.textContent, 'Canvas is unavailable.');
      assert.equal(harness.statusEl.classList.contains('hidden'), false);
      assert.equal(instances[0].closed, true);
    });

    it('shows continuation error and closes decoder when tick decode throws', async () => {
      const { MockImageDecoder, instances } = createMockImageDecoder({
        frames: [
          { displayWidth: 16, displayHeight: 16, duration: 20000 },
          { displayWidth: 16, displayHeight: 16, duration: 20000 },
        ],
        decodeErrorAt: 1,
      });
      const harness = createHarness({
        contentType: 'image/gif',
        startTime: 1000,
        ImageDecoder: MockImageDecoder,
      });
      await flushMicrotasks();

      harness.setNow(1020);
      await harness.runNextRaf(1020);

      assert.equal(harness.statusEl.textContent, 'Unable to continue this animation.');
      assert.equal(harness.statusEl.classList.contains('hidden'), false);
      assert.equal(instances[0].closed, true);
      assert.equal(harness.rafQueue.size, 0);
    });
  });

  describe('single /media fetch for static rasters and fallbacks', () => {
    it('loads static raster directly via img.src without fetch or ImageDecoder', async () => {
      const { MockImageDecoder, instances } = createMockImageDecoder({
        frames: [{ displayWidth: 64, displayHeight: 64, duration: 0 }],
      });
      const harness = createHarness({
        search: '?v=3&animated=0&kind=raster',
        contentType: 'image/webp',
        ImageDecoder: MockImageDecoder,
      });
      await flushMicrotasks();

      assert.equal(instances.length, 0);
      assert.equal(harness.createdBlobUrls.length, 0);
      assert.deepEqual(harness.mediaLoads, [
        { via: 'img.src', url: '/media?v=3' },
      ]);
      harness.image.onload();
      assert.equal(harness.image.classList.contains('hidden'), false);
      assert.equal(harness.statusEl.classList.contains('hidden'), true);
    });

    it('falls back to showNative via Blob URL on single-frame animated hint with 1 /media fetch', async () => {
      const { MockImageDecoder, instances } = createMockImageDecoder({
        frames: [{ displayWidth: 64, displayHeight: 64, duration: 0 }],
      });
      const harness = createHarness({
        search: '?v=4&animated=1&kind=raster',
        contentType: 'image/png',
        ImageDecoder: MockImageDecoder,
      });
      await flushMicrotasks();

      assert.equal(instances[0].closed, true);
      assert.equal(harness.rafQueue.size, 0);
      const serverFetches = harness.mediaLoads.filter((entry) => entry.url.startsWith('/media'));
      assert.deepEqual(serverFetches, [{ via: 'fetch', url: '/media?v=4' }]);
      assert.equal(harness.createdBlobUrls.length, 1);
      assert.equal(harness.image.src, harness.createdBlobUrls[0]);

      harness.image.onload();
      assert.equal(harness.image.classList.contains('hidden'), false);
      assert.equal(harness.statusEl.classList.contains('hidden'), true);
    });

    it('falls back to showNative via Blob URL when ImageDecoder is unavailable (1 /media fetch)', async () => {
      const harness = createHarness({
        search: '?v=5&animated=1&kind=raster',
        contentType: 'image/webp',
        ImageDecoder: undefined,
      });
      await flushMicrotasks();

      const serverFetches = harness.mediaLoads.filter((entry) => entry.url.startsWith('/media'));
      assert.deepEqual(serverFetches, [{ via: 'fetch', url: '/media?v=5' }]);
      assert.equal(harness.createdBlobUrls.length, 1);
      assert.equal(harness.image.src, harness.createdBlobUrls[0]);
      harness.image.onload();
      assert.equal(harness.image.classList.contains('hidden'), false);
      assert.equal(harness.statusEl.classList.contains('hidden'), true);
    });

    it('falls back to showNative via Blob URL when ImageDecoder.isTypeSupported returns false', async () => {
      const { MockImageDecoder } = createMockImageDecoder({ supported: false });
      const harness = createHarness({
        search: '?v=6&animated=1&kind=raster',
        contentType: 'image/avif',
        ImageDecoder: MockImageDecoder,
      });
      await flushMicrotasks();

      const serverFetches = harness.mediaLoads.filter((entry) => entry.url.startsWith('/media'));
      assert.deepEqual(serverFetches, [{ via: 'fetch', url: '/media?v=6' }]);
      assert.equal(harness.createdBlobUrls.length, 1);
      assert.equal(harness.image.src, harness.createdBlobUrls[0]);
      harness.image.onload();
      assert.equal(harness.image.classList.contains('hidden'), false);
      assert.equal(harness.statusEl.classList.contains('hidden'), true);
    });
  });

  describe('error surfacing and warm controller reload/reset', () => {
    it('surfaces specific Image is unavailable error on HTTP non-OK response', async () => {
      const { MockImageDecoder } = createMockImageDecoder();
      const harness = createHarness({
        ok: false,
        contentType: 'text/plain',
        ImageDecoder: MockImageDecoder,
      });
      await flushMicrotasks();

      assert.equal(harness.statusEl.textContent, 'Image is unavailable.');
      assert.equal(harness.statusEl.classList.contains('hidden'), false);
      assert.equal(harness.canvas.classList.contains('hidden'), true);
      assert.equal(harness.image.classList.contains('hidden'), true);
    });

    it('revokes Blob URLs, clears SVG styles, and reloads cleanly across warm controller switches', async () => {
      let currentResponse = {
        ok: true,
        headers: { get: () => 'image/svg+xml' },
        text: async () => '<svg width="120px" height="80px"></svg>',
        arrayBuffer: async () => new ArrayBuffer(8),
      };
      const harness = createHarness({
        search: '?v=1&animated=0&kind=svg',
        fetchImpl: async () => currentResponse,
      });
      await flushMicrotasks();

      assert.equal(harness.image.classList.contains('vector'), true);
      assert.equal(harness.image.style.getPropertyValue('--svg-width'), '120px');
      assert.equal(harness.image.style.getPropertyValue('--svg-height'), '80px');
      assert.equal(harness.createdBlobUrls.length, 1);
      const firstBlob = harness.createdBlobUrls[0];

      // Warm reload to a static raster revokes prior Blob URL and clears SVG state.
      harness.window.__quivitPreviewLoad(2, false, 'raster');
      await flushMicrotasks();

      assert.deepEqual(harness.revokedBlobUrls, [firstBlob]);
      assert.equal(harness.image.classList.contains('vector'), false);
      assert.equal(harness.image.style.getPropertyValue('--svg-width'), '');
      assert.equal(harness.image.style.getPropertyValue('--svg-height'), '');
      assert.equal(harness.image.src, '/media?v=2');
      harness.image.onload();
      assert.equal(harness.image.classList.contains('hidden'), false);

      // Warm reset hides elements and clears src cleanly.
      harness.window.__quivitPreviewReset();
      assert.equal(harness.image.classList.contains('hidden'), true);
      assert.equal(harness.canvas.classList.contains('hidden'), true);
      assert.equal(harness.statusEl.classList.contains('hidden'), true);
      assert.equal(harness.image.src, '');

      // Warm reload recovers cleanly even after an error.
      currentResponse = {
        ok: false,
        headers: { get: () => 'text/plain' },
        text: async () => '',
        arrayBuffer: async () => new ArrayBuffer(0),
      };
      harness.window.__quivitPreviewLoad(3, true, 'raster');
      await flushMicrotasks();
      assert.equal(harness.statusEl.textContent, 'Image is unavailable.');

      harness.window.__quivitPreviewLoad(4, false, 'raster');
      await flushMicrotasks();
      assert.equal(harness.statusEl.textContent, '');
      assert.equal(harness.image.src, '/media?v=4');
    });
  });

  describe('lifecycle cleanup', () => {
    for (const eventName of ['pagehide', 'beforeunload']) {
      it(`${eventName} closes decoder, revokes Blob URLs, and cancels pending rAF`, async () => {
        const { MockImageDecoder, instances } = createMockImageDecoder({
          frames: [
            { displayWidth: 16, displayHeight: 16, duration: 50000 },
            { displayWidth: 16, displayHeight: 16, duration: 50000 },
          ],
        });
        const harness = createHarness({
          contentType: 'image/gif',
          ImageDecoder: MockImageDecoder,
        });
        await flushMicrotasks();

        assert.equal(harness.rafQueue.size, 1);
        assert.equal(instances[0].closed, false);

        harness.window.dispatch(eventName);

        assert.equal(instances[0].closed, true);
        assert.equal(harness.rafQueue.size, 0);
        assert.ok(harness.cancelledRafs.length >= 1);
      });
    }

    it('cancels rAF when hidden and resumes when visible again', async () => {
      const { MockImageDecoder } = createMockImageDecoder({
        frames: [
          { displayWidth: 16, displayHeight: 16, duration: 50000 },
          { displayWidth: 16, displayHeight: 16, duration: 50000 },
        ],
      });
      const harness = createHarness({
        contentType: 'image/gif',
        ImageDecoder: MockImageDecoder,
      });
      await flushMicrotasks();
      assert.equal(harness.rafQueue.size, 1);

      harness.document.hidden = true;
      harness.document.dispatch('visibilitychange');
      assert.equal(harness.rafQueue.size, 0);

      harness.document.hidden = false;
      harness.document.dispatch('visibilitychange');
      assert.equal(harness.rafQueue.size, 1);
    });
  });
});
