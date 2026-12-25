const image = document.getElementById('image');
const canvas = document.getElementById('animation');
const status = document.getElementById('status');
const MAX_CANVAS_PIXELS = 16 * 1024 * 1024;
const MAX_CANVAS_EDGE = 4096;
const MIN_REPLAY_HOLD_MS = 2000;
let decoder = null;
let activeBlobUrl = null;
let stopped = false;
let loadToken = 0;
let frameIndex = 0;
let frameCount = 0;
let holdAtLoopEnd = false;
let duration = 100;
let deadline = 0;
let raf = 0;
let decoding = false;
let context = null;

function blockDragDrop(event) {
  event.preventDefault();
  if (event.dataTransfer) event.dataTransfer.dropEffect = 'none';
}

for (const type of ['dragover', 'drop']) {
  document.addEventListener(type, blockDragDrop, true);
}

function revokeBlobUrl() {
  if (!activeBlobUrl) return;
  const url = activeBlobUrl;
  activeBlobUrl = null;
  try { URL.revokeObjectURL(url); } catch { /* Already revoked. */ }
}

function stopPlayback() {
  cancelAnimationFrame(raf);
  raf = 0;
  decoding = false;
  frameIndex = 0;
  frameCount = 0;
  holdAtLoopEnd = false;
  duration = 100;
  deadline = 0;
  context = null;
  if (decoder) {
    try { decoder.close(); } catch { /* Already closed. */ }
    decoder = null;
  }
  revokeBlobUrl();
}

function showError(message) {
  status.textContent = message;
  status.classList.remove('hidden');
  canvas.classList.add('hidden');
  image.classList.add('hidden');
}

function errorMessage(err) {
  if (err && typeof err.message === 'string' && err.message.trim()) {
    return err.message;
  }
  return 'Unable to load this image preview.';
}

function close() {
  stopped = true;
  loadToken += 1;
  stopPlayback();
}

function resetView() {
  stopped = false;
  loadToken += 1;
  stopPlayback();
  image.onload = null;
  image.onerror = null;
  image.classList.add('hidden');
  image.classList.remove('vector');
  image.style.removeProperty('--svg-width');
  image.style.removeProperty('--svg-height');
  if (typeof image.removeAttribute === 'function') {
    image.removeAttribute('src');
  } else {
    image.src = '';
  }
  canvas.classList.add('hidden');
  status.classList.add('hidden');
  status.textContent = '';
}

function showNative(url, token) {
  image.onload = () => {
    if (stopped || token !== loadToken) return;
    status.classList.add('hidden');
    canvas.classList.add('hidden');
    image.classList.remove('hidden');
  };
  image.onerror = () => {
    if (stopped || token !== loadToken) return;
    showError('Unable to display this image.');
  };
  image.src = url;
}

function showNativeBlob(blob, token) {
  revokeBlobUrl();
  activeBlobUrl = URL.createObjectURL(blob);
  showNative(activeBlobUrl, token);
}

function applySvgSize(text) {
  const svg = new DOMParser().parseFromString(text, 'image/svg+xml').documentElement;
  image.classList.add('vector');
  if (svg.localName !== 'svg' || svg.namespaceURI !== 'http://www.w3.org/2000/svg') return;
  // The wrapper CSP blocks parsed inline styles; this sheet is never attached.
  const sheet = new CSSStyleSheet();
  sheet.replaceSync('svg {}');
  const style = sheet.cssRules[0].style;
  style.cssText = svg.getAttribute('style') || '';
  for (const dimension of ['width', 'height']) {
    const value = (style.getPropertyValue(dimension) || svg.getAttribute(dimension) || '').trim();
    const length = value.match(/^(\+?(?:\d+\.?\d*|\.\d+)(?:e[+-]?\d+)?)(px|cm|mm|q|in|pt|pc)?$/i);
    if (length) {
      image.style.setProperty(`--svg-${dimension}`, `${length[1]}${length[2] || 'px'}`);
    }
  }
}

async function paintFrame(index, first = false, token = loadToken) {
  const result = await decoder.decode({ frameIndex: index });
  const frame = result.image;
  try {
    if (stopped || token !== loadToken) return;
    if (first) {
      const width = frame.displayWidth;
      const height = frame.displayHeight;
      const scale = Math.min(1, MAX_CANVAS_EDGE / width, MAX_CANVAS_EDGE / height,
        Math.sqrt(MAX_CANVAS_PIXELS / (width * height)));
      canvas.width = Math.max(1, Math.round(width * scale));
      canvas.height = Math.max(1, Math.round(height * scale));
      context = canvas.getContext('2d', { alpha: true });
      if (!context) throw new Error('Canvas is unavailable.');
      canvas.classList.remove('hidden');
      status.classList.add('hidden');
    }
    context.clearRect(0, 0, canvas.width, canvas.height);
    context.drawImage(frame, 0, 0, canvas.width, canvas.height);
    duration = Math.max(10, Math.min(60000, (frame.duration || 100000) / 1000));
    if (holdAtLoopEnd && index === frameCount - 1) {
      duration = Math.max(duration, MIN_REPLAY_HOLD_MS);
    }
  } finally {
    frame.close();
  }
}

async function tick(now) {
  const token = loadToken;
  if (stopped || document.hidden || decoding || !decoder) return;
  if (now >= deadline) {
    decoding = true;
    try {
      frameIndex = (frameIndex + 1) % frameCount;
      await paintFrame(frameIndex, false, token);
      if (stopped || token !== loadToken) return;
      // Loop boundaries use paint time so catch-up cannot consume the end hold or first frame.
      if (holdAtLoopEnd && (frameIndex === frameCount - 1 || frameIndex === 0)) {
        deadline = performance.now() + duration;
      } else {
        deadline += duration;
      }
      if (now - deadline > 1000) deadline = performance.now() + duration;
    } catch {
      if (!stopped && token === loadToken) {
        showError('Unable to continue this animation.');
        stopPlayback();
      }
      return;
    } finally {
      if (token === loadToken) decoding = false;
    }
  }
  if (!stopped && token === loadToken && !document.hidden && decoder) {
    raf = requestAnimationFrame(tick);
  }
}

document.addEventListener('visibilitychange', () => {
  cancelAnimationFrame(raf);
  raf = 0;
  if (!stopped && decoder && context && !document.hidden && !decoding) {
    deadline = performance.now() + duration;
    raf = requestAnimationFrame(tick);
  }
});
window.addEventListener('pagehide', close);
window.addEventListener('beforeunload', close);

function parseInitialOptions() {
  const search = typeof window !== 'undefined' && window.location ? window.location.search : '';
  if (!search) return { version: null, animated: null, kind: null };
  const params = new URLSearchParams(search);
  const version = params.get('v');
  const animatedParam = params.get('animated');
  const animated = animatedParam === '1' ? true : animatedParam === '0' ? false : null;
  const kind = params.get('kind');
  return { version, animated, kind };
}

function mediaUrl(version) {
  return version !== null && version !== undefined && version !== ''
    ? `/media?v=${encodeURIComponent(String(version))}`
    : '/media';
}

async function start(options = {}) {
  const token = loadToken;
  const url = mediaUrl(options.version);
  const kind = options.kind ?? null;
  const animated = options.animated ?? null;

  try {
    if (kind === 'raster' && animated === false) {
      showNative(url, token);
      return;
    }

    const response = await fetch(url);
    if (stopped || token !== loadToken) return;
    if (!response.ok) throw new Error('Image is unavailable.');

    const contentTypeHeader = response.headers.get('content-type') || '';
    const type = contentTypeHeader.split(';')[0].trim().toLowerCase();

    if (kind === 'svg' || type === 'image/svg+xml') {
      const text = await response.text();
      if (stopped || token !== loadToken) return;
      applySvgSize(text);
      showNativeBlob(new Blob([text], { type: 'image/svg+xml' }), token);
      return;
    }

    const bytes = await response.arrayBuffer();
    if (stopped || token !== loadToken) return;

    if (typeof ImageDecoder === 'undefined' || !await ImageDecoder.isTypeSupported(type)) {
      if (stopped || token !== loadToken) return;
      showNativeBlob(new Blob([bytes], { type: type || 'application/octet-stream' }), token);
      return;
    }
    if (stopped || token !== loadToken) return;

    decoder = new ImageDecoder({ data: bytes, type });
    await Promise.all([decoder.completed, decoder.tracks.ready]);
    if (stopped || token !== loadToken) return;

    for (const track of decoder.tracks) {
      if (track.animated) {
        track.selected = true;
        break;
      }
    }
    const track = decoder.tracks.selectedTrack;
    frameCount = track?.frameCount || 0;
    holdAtLoopEnd = Number.isFinite(track?.repetitionCount);
    if (frameCount === 0) throw new Error('Image contains no readable frames.');
    if (frameCount < 2) {
      decoder.close();
      decoder = null;
      showNativeBlob(new Blob([bytes], { type: type || 'application/octet-stream' }), token);
      return;
    }

    await paintFrame(0, true, token);
    if (stopped || token !== loadToken) return;
    deadline = performance.now() + duration;
    raf = requestAnimationFrame(tick);
  } catch (err) {
    if (!stopped && token === loadToken) {
      showError(errorMessage(err));
    }
    stopPlayback();
  }
}

window.__quivitPreviewReset = resetView;
window.__quivitPreviewLoad = (version, animated, kind) => {
  resetView();
  return start({ version, animated, kind });
};

start(parseInitialOptions());
