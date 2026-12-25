/**
 * manhwaStrip.js: continuous column loader for the manhwa vertical strip.
 *
 * Owns #manhwa-strip and the .manhwa-active class on #viewport.
 * Appends every image entry top-down at 1:1 scale with transform-based
 * pan and zoom via viewportState. Slots reserve estimated heights before
 * decode and correct after without jumping the view. An item-count buffer
 * around the anchor mounts images before they scroll into view.
 */

import { ViewportCore as Core, hostsWorkspaceSurface } from '../shared/workspaceHost.js';
import { BoundedMap } from '../services/cache.js';
import { FsUtils } from '../fsUtils.js';
import { getCachedArchiveBlob } from '../services/archiveImageCache.js';
import { computeColumnOffsets, columnCenterY, columnCenterTy, findAnchorIndex, computeWindowRange, seamOverlapForScale, computeTopAlignTy, computeBottomAlignTy, computeSlotHue, computeStripFitScale, firstLastHighlight } from '../services/viewerMath.js';
import { createIcoCell, createIcoContainer, mirroredGrillAngle } from './icoCells.js';
import { Statusbar } from '../menubar/statusbar.js';
import { initManhwaAudio, ManhwaAudio } from './manhwaAudio.js';

/** Max img nodes kept in the free pool after eviction. */
const STRIP_POOL_CAP = 10;

/** Max video nodes kept in the free pool after eviction. */
const STRIP_VIDEO_POOL_CAP = 4;

/** Volume a pooled video node resets to on release. */
const STRIP_DEFAULT_VOLUME = 0.5;

/** Item-count buffer behind the anchor. Strict 1-image policy: index based,
 * so wrong height estimates never misalign it. */
const STRIP_BEHIND_COUNT = 1;

/** Item-count buffer ahead of the anchor. 1 image only. Anything outside
 * [anchor - BEHIND, anchor + AHEAD] unmounts. */
const STRIP_AHEAD_COUNT = 1;

/** Max completed off-DOM prefetched images retained in memory. Sized to hold both ahead and behind targets without ping-pong eviction. */
const PREFETCH_CACHE_CAPACITY = 4;

/** Items preloaded beyond the mount window, in pan direction. Strict 1. */
const PREFETCH_AHEAD_COUNT = 1;

/** Entries past the mount window to warm in the Rust zip LRU, per side.
 * Covers the 1-ahead mount plus its prefetch, nothing more. */
const BACKEND_WARM_AHEAD = 2;

/** Max concurrent in-flight prefetch decodes. */
const PREFETCH_CONCURRENT_MAX = 2;

/** Hold-sync heartbeat. OS key repeat resets the 100 ms settle timer faster
 * than it fires, so the panel starves until key-up. Syncing the anchor at
 * this interval keeps the panel following mid-hold; settle still commits. */
const STRIP_SYNC_HEARTBEAT_MS = 150;

/** Initial estimated height for images before decode. Widths are never
 * estimated: they resolve from first reported dims (decode or sweep). */
const DEFAULT_ESTIMATED_HEIGHT = 1200;

/**
 * Widest width observed for the current container. Fed by the backend
 * header sweep and the decode pipeline alike; backend reports always win
 * by overwrite. Reset on every container change, never reused.
 * SVG measured dims feed it; ICO row totals stay out.
 */
let _trackedMaxWidth = null;
let _scanContainerKey = null;
function _widthEstimate() {
  return _trackedMaxWidth || 0;
}

/** First-paint gate: entry layout waits for first reported dims so the
 * column never paints from a guess. Opens on first decode, first sweep
 * report, sweep completion, or timeout, whichever lands first. */
const WIDTH_GATE_TIMEOUT_MS = 2000;
const GATE_PROBE_ALL_LIMIT = 4;
let _widthGateKey = null;
let _widthGateTimer = 0;
let _widthGateToggle = false;

function _fireScan() {
  const isArchive = _lastMode === 'archive';
  const container = isArchive ? _lastArchivePath : _lastDirectory;
  if (!container) return;
  _scanContainerKey = container;
  FsUtils.scanContainerMaxWidth(container, isArchive).catch(() => {});
}

function _onMaxWidthReport(container, maxWidth, done = false) {
  if (!_active || container !== _scanContainerKey) return;
  if (maxWidth <= 0 && !done) return;
  let grew = false;
  if (maxWidth > 0 && maxWidth > (_trackedMaxWidth || 0)) {
    _trackedMaxWidth = maxWidth;
    for (let i = 0; i < _imageIndex.length; i++) {
      const item = _imageIndex[i];
      if (item.decoded) continue;
      const name = item.entry?.name || item.entry?.path || '';
      if (/\.svg($|[?#])/i.test(name) || FsUtils.isIco(name)) continue;
      item.naturalWidth = _trackedMaxWidth;
      const slot = _slots.get(i);
      if (slot) _setSlotDimensions(slot, _trackedMaxWidth);
    }
    grew = true;
  }
  if (grew) {
    const fit = Core.getState()?.fitMode || _lastFitMode;
    const quiet = performance.now() - _lastPanAt >= 150 && performance.now() - _lastZoomAt >= 150;
    if ((_entryRefreshArmed || quiet) && ['width', 'width-if-larger', 'window', 'window-if-larger'].includes(fit)) {
      // Width sweep changes column width. Flush path re-resolves scale
      // through _resolveStripFitScale, covering Behavior 1 and Behavior 2
      // width inheritance. Height-only fits skip: scaleY is width independent.
      _entryRefreshPending = true;
    }
  }
  _maybeOpenWidthGate();
  _requestLayout();
}

/** Open the first-paint width gate when first dims are in. The gate fires
 * once per container entry, on the first backend report, sweep completion,
 * decoded item, or timeout, whichever lands first. */
function _maybeOpenWidthGate() {
  if (_widthGateKey === null || !_active) return;
  if (_widthGateToggle && _imageIndex.length <= GATE_PROBE_ALL_LIMIT && !_imageIndex.every((it) => it.decoded)) return;
  const wasToggle = _widthGateToggle;
  _widthGateKey = null;
  _widthGateToggle = false;
  if (_widthGateTimer) {
    clearTimeout(_widthGateTimer);
    _widthGateTimer = 0;
  }
  _finishContainerEntry(wasToggle);
}

function _clearWidthGate() {
  _widthGateKey = null;
  _widthGateToggle = false;
  if (_widthGateTimer) {
    clearTimeout(_widthGateTimer);
    _widthGateTimer = 0;
  }
}

/** Hold first paint until first reported dims land. Runs immediately when
 * dims are already known (carried, hydrated, or empty index); otherwise
 * waits for the first decode, sweep report, sweep completion, or timeout. */
function _openWidthGate(isToggle = false) {
  _clearWidthGate();
  const ready = _imageIndex.length === 0 ||
    (isToggle && _imageIndex.length <= GATE_PROBE_ALL_LIMIT ? _imageIndex.every((it) => it.decoded) : _imageIndex.some((it) => it.decoded));
  if (ready) {
    _finishContainerEntry(isToggle);
    return;
  }
  const st = Core.getState();
  _widthGateKey = st.mode === 'archive' ? (st.archivePath || '') : (st.directory || '');
  _widthGateToggle = isToggle;
  _probeGateDims();
  _widthGateTimer = setTimeout(() => {
    _widthGateKey = null;
    _widthGateTimer = 0;
    const wasToggle = _widthGateToggle;
    _widthGateToggle = false;
    _finishContainerEntry(wasToggle);
  }, WIDTH_GATE_TIMEOUT_MS);
}

/** Upfront decode of the entry target so first paint resolves from real
 * dims. Stale probes (rebuilt index or already decoded) no-op; failures
 * leave the gate to the sweep, completion, or timeout. */
function _probeGateDims() {
  const targets = (_imageIndex.length <= GATE_PROBE_ALL_LIMIT)
    ? _imageIndex.map((_, i) => i).filter((i) => !_imageIndex[i]?.decoded)
    : [(_anchorImgIdx >= 0 ? _anchorImgIdx : 0)];
  for (const imgIdx of targets) {
    const item = _imageIndex[imgIdx];
    if (!item || item.decoded) continue;
    let src = null;
    try {
      src = _buildSrc(item.entry, Core.getState());
    } catch {
      src = null;
    }
    if (!src) continue;
    const done = (w, h) => {
      // A real decode may land while the probe is in flight (ICO rows
      // resolve totals through the mount queue). Never clobber it.
      if (_imageIndex[imgIdx] !== item || item.decoded || w <= 0 || h <= 0) return;
      _onItemDecoded(imgIdx, w, h);
    };
    if (item.kind === 'video') {
      const probe = document.createElement('video');
      probe.preload = 'metadata';
      probe.muted = true;
      probe.crossOrigin = 'anonymous';
      probe.onloadedmetadata = () => done(probe.videoWidth || 0, probe.videoHeight || 0);
      probe.onerror = () => {};
      probe.src = src;
      continue;
    }
    const probe = new Image();
    probe.crossOrigin = 'anonymous';
    probe.decoding = 'async';
    probe.onload = () => done(probe.naturalWidth || 0, probe.naturalHeight || 0);
    probe.onerror = () => {};
    probe.src = src;
  }
}

/** Complete a gated container entry once first dims are in. Re-resolves
 * the anchor so mid-gate navigation is honored, then runs the standard
 * entry sequence against observed widths. Toggles keep legacy fits. */
function _finishContainerEntry(isToggle = false) {
  if (!_active) return;
  _anchorImgIdx = _resolveOpenAnchor(Core.getState());
  _initEstimatedDimensions();
  _updateLayout();

  const fitMode = _lastFitMode || Core.getState()?.fitMode || 'none';
  const targetScale = _resolveStripFitScale(fitMode, false, _anchorImgIdx);
  const vh = _viewport?.clientHeight || 800;
  const colH = (_layout.totalHeight || 0) * targetScale;
  const colFits = colH <= vh + 0.5 || _imageIndex.length <= 1;
  const isMiddle = 0 < _anchorImgIdx && _anchorImgIdx < _imageIndex.length - 1;

  if (_anchorImgIdx >= 0 && (colFits || isMiddle)) {
    _anchorHoldover = _anchorImgIdx;
    _anchorHoldoverAlignTop = false;
  }

  if (_anchorImgIdx < 0) {
    // Behavior 1 entry: no image selection, whole-column fit. The overlay
    // stays up, but scan, window, and settle still run.
    _applyFitMode(_lastFitMode, null, false, false);
    _armEntryRefresh(false);
  } else if (isToggle) {
    // Toggling the view on keeps legacy whole-column fits. Fresh-open
    // semantics belong to directory opens below.
    const alignTop = (colFits || isMiddle) ? false : STRIP_TOP_ALIGN_FITS.includes(_lastFitMode);
    _applyFitMode(_lastFitMode, _anchorImgIdx, alignTop, false);
    _armEntryRefresh(false);
  } else {
    const state = Core.getState();
    const openFirst = state?.config?.frontend_data?.open_first_image === true;
    const openAtStart = _anchorImgIdx === 0;
    const isTargetEntry = !!state?.hasTargetEntry;
    const isEntryActiveImage = isTargetEntry || (openAtStart && openFirst);
    const alignTop = (colFits || isMiddle)
      ? false
      : (STRIP_TOP_ALIGN_FITS.includes(_lastFitMode) && (openAtStart || isTargetEntry));

    _applyFitMode(
      _lastFitMode,
      _anchorImgIdx,
      alignTop,
      isEntryActiveImage
    );
    _armEntryRefresh(isEntryActiveImage);
  }

  _updateWindow();
  _scheduleSettle();
}

let _viewport = null;
let _strip = null;
let _viewportState = null;
let _active = false;
let _initialized = false;
let _topSpacer = null;
let _bottomSpacer = null;

/** Filtered strip entries: { listIndex, entry, imgIdx, kind, naturalWidth, naturalHeight, decoded }[].
 * kind is 'image', 'video', or 'svg'. Videos hold rows like images do; video nodes
 * mount into their slots once the video slice lands. */
let _imageIndex = [];

/** Reverse map: listIndex → imgIdx (position in _imageIndex). */
const _listToImgIdx = new Map();

/** Map from imgIdx → slot container element for currently mounted items. */
const _slots = new Map();

/** Map from imgIdx → DOM img node for currently mounted items. */
const _mounted = new Map();

/** Mounted slots that need per-frame rendering under the column filter:
 * video (always). The column pipeline reads this through getManhwaColumnSnapshot()
 * to decide cached vs live texture upload. */
const _liveSlots = new Set();

/** Map from imgIdx to live kind: 'video' | 'raster' | 'svg'.
 * Mirrors _liveSlots for animated entries discovered via checkIsAnimated. */
const _liveTypes = new Map();

/** Map from imgIdx → off-DOM Image currently decoding ahead of the window. */
const _prefetching = new Map();

/** Map from imgIdx → off-DOM Image that finished prefetch and is ready for instant mount. */
const _prefetchedImages = new Map();

/** Free pool of recycled img nodes. */
const _freePool = [];

/** Free pool of recycled video nodes. Never mixed with the img pool. */
const _freeVideoPool = [];

/** Max slot container nodes kept in the free pool after eviction. */
const SLOT_POOL_CAP = 15;

/** Free pool of recycled slot container nodes. */
const _freeSlotPool = [];

/** Current column layout: { widestWidth, columnWidth, totalHeight, offsets }. */
let _layout = { widestWidth: 0, columnWidth: 0, totalHeight: 0, offsets: [] };

let _anchorImgIdx = 0;
let _lastList = null;
let _lastMode = null;
let _lastArchivePath = null;
let _lastDirectory = null;
let _lastArchiveEncryption = null;
let _lastMediaRevision = 0;
let _anchorUpdateInProgress = false;
let _settleTimer = null;
/** Last backend warm key. Skips repeat warms while the window is static. */
let _lastBackendWarmKey = null;
let _lastTy = null;
let _lastPanAt = 0;
/** Last viewport scale change. Zoom and fit steps reschedule the debounced
 * settle like pans do, so without this the file list lags them whenever
 * decode bursts keep resetting the settle timer. */
let _lastZoomAt = 0;
let _lastHeartbeatAt = 0;
let _lastScale = null;
let _lastFlipY = null;
let _lastFitMode = null;
let _lastFitModeGen = -1;
/** Reapply the current column fit after ICO dimensions replace placeholders. */
let _fitRefreshPending = false;
/** One-shot entry refit. Entry scale derives from estimates, so the first
 * resolved raster width replays the entry fit once against real dims.
 * _entryRefreshEntry replays the arming fit's semantics: directory opens use
 * the fresh-open clamp, toggles replay legacy whole-column math. */
let _entryRefreshArmed = false;
let _entryRefreshArmedAt = 0;
let _entryRefreshPending = false;
let _entryRefreshEntry = false;

/** Sequential decode queue. Fresh items decode off-DOM here in scroll order
 * and mount only with known dims, so images never paint at estimated size.
 * Entries are { imgIdx, item, state }; no DOM node exists until decode. */
let _mountQueue = [];
/** imgIdx of the item currently decoding through the queue, -1 if idle. */
let _mountInFlight = -1;
/** Coalesced layout pass for decode bursts. One rebuild per frame. */
let _layoutRaf = 0;

/** Session cache for resolved per-size ICO arrays. */
const ICO_CACHE_CAPACITY = 50;
const _icoCache = new BoundedMap(ICO_CACHE_CAPACITY);

function _getIcoKey(entry, state) {
  const path = state.mode === 'archive' ? `${state.archivePath}:${entry.name}` : entry.path;
  return `${path}|${state.mediaRevision || 0}`;
}

function _resolveIco(entry, state) {
  const raw = state.mode === 'archive'
    ? FsUtils.getArchiveIcoSources(state.archivePath, entry.name)
    : FsUtils.getIcoSources(entry.path);
  return Promise.resolve(raw);
}

function _claimIcoSlot(imgIdx, item, slot, sizes) {
  for (const old of Array.from(slot.querySelectorAll(':scope > img, :scope > video, :scope > .ico-container'))) {
    _detachStripNode(old);
  }
  slot.dataset.ico = 'true';
  const container = createIcoContainer();
  container.dataset.imgIdx = String(imgIdx);
  if (item?.listIndex !== undefined) container.dataset.listIndex = String(item.listIndex);
  let firstImg = null;
  sizes.forEach((s, idx) => {
    const { cell, img: im } = createIcoCell(s, idx, sizes.length);
    if (im) {
      im.decoding = 'async';
      im.draggable = false;
      im.crossOrigin = 'anonymous';
      im.dataset.imgIdx = String(imgIdx);
      im.alt = item.entry?.name || '';
      im.src = s.data_url;
      if (!firstImg) firstImg = im;
    }
    container.appendChild(cell);
  });
  slot.appendChild(container);
  if (item) {
    if (item.kind === 'image' || !item.kind) _classifyAnimatedSlot(imgIdx, item);
  }
  _mounted.set(imgIdx, container);
  _onSlotMounted?.(imgIdx, imgIdx === _anchorImgIdx);
}

function _buildSrc(entry, state) {
  const name = entry.name || entry.path || '';
  if (FsUtils.isIco(name)) {
    const key = _getIcoKey(entry, state);
    if (_icoCache.has(key)) return FsUtils.firstIcoSrc(_icoCache.get(key));
  }
  if (state.mode === 'archive') {
    const archiveSrc = FsUtils.buildArchiveSrc(state.archivePath, entry.name);
    const cached = getCachedArchiveBlob(archiveSrc);
    if (cached) return cached;
    return archiveSrc;
  }
  return FsUtils.buildFileSrcSync(entry.path);
}

/** Pending downloads hold no slot and no height. They join the index when
 * their bytes land instead of painting placeholders that later shift. */
function _isPendingEntry(entry) {
  if (!entry || entry.is_dir || entry.is_parent) return false;
  if ((entry.size || 0) === 0) return true;
  try {
    if (Core.isPlaceholder(entry.path || entry.name || '')) return true;
  } catch {
    // Registry unavailable: size check above already decided.
  }
  return false;
}

function _isSvgEntry(entry) {
  const name = entry?.name || entry?.path || '';
  return /\.svg($|[?#])/i.test(name);
}

/** Raster extensions that can carry animation. APNG rides on .png. */
function _isAnimCandidateExt(name) {
  return /\.(gif|webp|png|apng|avif)($|[?#])/i.test(name || '');
}

function _animArgsFor(entry) {
  const st = Core.getState() || {};
  const mode = st.mode ?? _lastMode;
  const archivePath = st.archivePath ?? _lastArchivePath;
  if (mode === 'archive' && archivePath) {
    return { pathArg: entry.name || entry.path, archiveArg: archivePath };
  }
  return { pathArg: entry.path, archiveArg: null };
}

/** Async animation probe for a freshly claimed slot. Fire-and-forget:
 * the slot mounts as still, then joins _liveSlots when IPC confirms motion.
 * Stale probes (rebuild, evict, deactivate) exit without touching state. */
function _classifyAnimatedSlot(imgIdx, item) {
  if (!item?.entry) return;
  const kind = item.kind;
  if (kind !== 'svg' && kind !== 'image') return;
  if (kind === 'image' && !_isAnimCandidateExt(item.entry.name || item.entry.path)) return;
  const { pathArg, archiveArg } = _animArgsFor(item.entry);
  if (!pathArg) return;
  const wantType = kind === 'svg' ? 'svg' : 'raster';
  Core.checkIsAnimated(pathArg, archiveArg).then((animStatus) => {
    if (!_active) return;
    if (_imageIndex[imgIdx] !== item) return;
    if (!_mounted.has(imgIdx)) return;
    if (!animStatus?.is_animated) return;
    _liveTypes.set(imgIdx, wantType);
    _liveSlots.add(imgIdx);
    _onSlotMounted?.(imgIdx, imgIdx === _anchorImgIdx);
  }).catch(() => {});
}

function _buildImageIndex(list) {
  const result = [];
  _listToImgIdx.clear();
  for (let i = 0; i < list.length; i++) {
    const entry = list[i];
    if (FsUtils.isImageEntry(entry) && !_isPendingEntry(entry)) {
      const imgIdx = result.length;
      result.push({
        listIndex: i,
        entry,
        imgIdx,
        kind: FsUtils.isVideoEntry(entry) ? 'video' : _isSvgEntry(entry) ? 'svg' : 'image',
        naturalWidth: 0,
        naturalHeight: 0,
        decoded: false,
      });
      _listToImgIdx.set(i, imgIdx);
    }
  }
  return result;
}

function _setSlotDimensions(slot, width, height) {
  if (!slot) return;
  if (width !== undefined) slot.style.setProperty('--slot-width', `${width}px`);
  if (height !== undefined) slot.style.setProperty('--slot-height', `${height}px`);
}

function _acquireNode() {
  if (_freePool.length > 0) return _freePool.pop();
  const img = document.createElement('img');
  img.crossOrigin = 'anonymous';
  img.decoding = 'async';
  img.draggable = false;
  img.alt = '';
  return img;
}

function _releaseNode(img) {
  img.onload = null;
  img.onerror = null;
  img.removeAttribute('src');
  img.removeAttribute('data-list-index');
  img.removeAttribute('data-img-idx');
  img.removeAttribute('style');
  if (_freePool.length < STRIP_POOL_CAP) {
    _freePool.push(img);
  }
}

function _acquireVideoNode() {
  if (_freeVideoPool.length > 0) return _freeVideoPool.pop();
  const video = document.createElement('video');
  video.crossOrigin = 'anonymous';
  video.loop = true;
  video.muted = true;
  video.playsInline = true;
  video.preload = 'metadata';
  video.draggable = false;
  return video;
}

function _releaseVideoNode(video) {
  video.onloadedmetadata = null;
  video.onerror = null;
  video.pause();
  video.muted = true;
  video.volume = STRIP_DEFAULT_VOLUME;
  video.removeAttribute('src');
  video.load();
  video.removeAttribute('data-list-index');
  video.removeAttribute('data-img-idx');
  video.removeAttribute('style');
  if (_freeVideoPool.length < STRIP_VIDEO_POOL_CAP) {
    _freeVideoPool.push(video);
  }
}

/** Release a strip node to its own pool. Img and video pools never mix. ICO containers detach instead of pooling. */
function _releaseStripNode(node) {
  if (!node) return;
  if (node.tagName === 'VIDEO') _releaseVideoNode(node);
  else if (node.tagName === 'IMG') _releaseNode(node);
}

/** Unhook a slot child without pooling. Evict paths pool via _releaseStripNode. */
function _detachStripNode(node) {
  node.onload = null;
  node.onerror = null;
  node.onloadedmetadata = null;
  if (node.tagName === 'VIDEO') node.pause();
  node.remove();
}

/** Shared mount handlers. One pair serves all slots, keyed by dataset.imgIdx. */
function _handleStripImgLoad(event) {
  const img = event?.currentTarget;
  const imgIdx = Number(img?.dataset?.imgIdx);
  if (!Number.isFinite(imgIdx)) return;
  _onItemDecoded(imgIdx, img.naturalWidth, img.naturalHeight);
  if (_mountInFlight === imgIdx) {
    _mountInFlight = -1;
    _advanceMountQueue();
  }
}

function _handleStripImgError(event) {
  const img = event?.currentTarget;
  const imgIdx = Number(img?.dataset?.imgIdx);
  if (!Number.isFinite(imgIdx)) return;
  const item = _imageIndex[imgIdx];
  // No failure UI by policy.
  _onItemDecoded(imgIdx, item?.naturalWidth || _widthEstimate(), item?.naturalHeight || DEFAULT_ESTIMATED_HEIGHT);
  if (_mountInFlight === imgIdx) {
    _mountInFlight = -1;
    _advanceMountQueue();
  }
}

/** Shared video mount handlers. Mirror the img pair, keyed by dataset.imgIdx. */
function _handleStripVideoMetadata(event) {
  const video = event?.currentTarget;
  const imgIdx = Number(video?.dataset?.imgIdx);
  if (!Number.isFinite(imgIdx)) return;
  _onItemDecoded(imgIdx, video.videoWidth, video.videoHeight);
  if (_mountInFlight === imgIdx) {
    _mountInFlight = -1;
    _advanceMountQueue();
  }
}

function _handleStripVideoError(event) {
  const video = event?.currentTarget;
  const imgIdx = Number(video?.dataset?.imgIdx);
  if (!Number.isFinite(imgIdx)) return;
  const item = _imageIndex[imgIdx];
  // No failure UI by policy.
  _onItemDecoded(imgIdx, item?.naturalWidth || _widthEstimate(), item?.naturalHeight || DEFAULT_ESTIMATED_HEIGHT);
  if (_mountInFlight === imgIdx) {
    _mountInFlight = -1;
    _advanceMountQueue();
  }
}

function _trimPrefetchCache() {
  while (_prefetchedImages.size > PREFETCH_CACHE_CAPACITY) {
    let furthestIdx = -1;
    let maxDist = -1;
    for (const idx of _prefetchedImages.keys()) {
      const dist = Math.abs(idx - _anchorImgIdx);
      if (dist > maxDist) {
        maxDist = dist;
        furthestIdx = idx;
      }
    }
    if (furthestIdx === -1) break;
    const oldNode = _prefetchedImages.get(furthestIdx);
    _prefetchedImages.delete(furthestIdx);
    _releaseStripNode(oldNode);
  }
}

function _ensureStripSpacers() {
  if (!_strip) return;
  _topSpacer = _strip.querySelector('#manhwa-strip-spacer-top');
  if (!_topSpacer) {
    _topSpacer = document.createElement('div');
    _topSpacer.id = 'manhwa-strip-spacer-top';
    _strip.appendChild(_topSpacer);
  }
  _bottomSpacer = _strip.querySelector('#manhwa-strip-spacer-bottom');
  if (!_bottomSpacer) {
    _bottomSpacer = document.createElement('div');
    _bottomSpacer.id = 'manhwa-strip-spacer-bottom';
    _strip.appendChild(_bottomSpacer);
  }
}

function _updateSpacers(startIndex, endIndex) {
  if (!_strip) return;
  _strip.style.setProperty('--strip-width', `${_layout.widestWidth || 0}px`);
  if (!_layout.offsets || !_layout.offsets.length) {
    _strip.style.setProperty('--strip-spacer-top', '0px');
    _strip.style.setProperty('--strip-spacer-bottom', '0px');
    return;
  }
  const total = _imageIndex.length;
  if (startIndex < 0 || endIndex < 0 || startIndex >= total || endIndex >= total || startIndex > endIndex) {
    _strip.style.setProperty('--strip-spacer-top', '0px');
    _strip.style.setProperty('--strip-spacer-bottom', `${_layout.totalHeight || 0}px`);
    return;
  }
  const topH = _layout.offsets[startIndex] ? _layout.offsets[startIndex].top : 0;
  const bottomH = _layout.offsets[endIndex] ? Math.max(0, _layout.totalHeight - _layout.offsets[endIndex].bottom) : 0;
  _strip.style.setProperty('--strip-spacer-top', `${topH}px`);
  _strip.style.setProperty('--strip-spacer-bottom', `${bottomH}px`);
}

function _syncMountedSpacers() {
  if (_slots.size === 0) {
    _updateSpacers(-1, -1);
    return;
  }
  let minIdx = Infinity;
  let maxIdx = -Infinity;
  for (const idx of _slots.keys()) {
    if (idx < minIdx) minIdx = idx;
    if (idx > maxIdx) maxIdx = idx;
  }
  _updateSpacers(minIdx, maxIdx);
}

function _createSlotNode() {
  const slot = document.createElement('div');
  slot.className = 'manhwa-slot';
  const backdrop = document.createElement('div');
  backdrop.className = 'manhwa-slot-backdrop';
  slot.appendChild(backdrop);
  return slot;
}

function _acquireSlotNode(item, total) {
  const slot = _freeSlotPool.length > 0 ? _freeSlotPool.pop() : _createSlotNode();
  slot.className = 'manhwa-slot';
  slot.dataset.imgIdx = String(item.imgIdx);
  slot.dataset.listIndex = String(item.listIndex);
  slot.dataset.kind = item.kind || 'image';
  const entryName = item.entry?.name || item.entry?.path || '';
  if (FsUtils.isIco(entryName)) slot.dataset.ico = 'true';
  else delete slot.dataset.ico;
  _setSlotDimensions(slot, item.naturalWidth, item.naturalHeight);
  if (item.decoded) {
    slot.dataset.ready = 'true';
  } else {
    delete slot.dataset.ready;
  }
  if (total > 1) {
    slot.style.setProperty('--slot-backdrop-bg', computeSlotHue(item.imgIdx, total));
  } else {
    slot.style.removeProperty('--slot-backdrop-bg');
  }
  return slot;
}

function _releaseSlotNode(slot) {
  const releasedIdx = Number(slot.dataset.imgIdx);
  if (Number.isFinite(releasedIdx)) ManhwaAudio.detach(releasedIdx, { reset: true });
  slot.removeAttribute('data-img-idx');
  slot.removeAttribute('data-list-index');
  slot.removeAttribute('data-kind');
  slot.removeAttribute('data-ico');
  delete slot.dataset.ready;
  slot.style.removeProperty('--slot-width');
  slot.style.removeProperty('--slot-height');
  slot.style.removeProperty('--slot-backdrop-bg');
  for (const child of slot.querySelectorAll(':scope > img, :scope > video, :scope > .ico-container')) {
    _detachStripNode(child);
  }
  if (_freeSlotPool.length < SLOT_POOL_CAP) {
    _freeSlotPool.push(slot);
  }
}

function _insertSlotOrdered(slot, imgIdx) {
  if (!_strip) return;
  const existingSlots = _strip.querySelectorAll('.manhwa-slot');
  for (const existing of existingSlots) {
    const existingIdx = Number(existing.dataset.imgIdx);
    if (existingIdx > imgIdx) {
      _strip.insertBefore(slot, existing);
      return;
    }
  }
  if (_bottomSpacer && _bottomSpacer.parentNode === _strip) {
    _strip.insertBefore(slot, _bottomSpacer);
  } else {
    _strip.appendChild(slot);
  }
}

function _initEstimatedDimensions() {
  const total = _imageIndex.length;
  const sampleDecoded = _imageIndex.find((it) => it.decoded && it.naturalHeight > 0);
  for (let i = 0; i < total; i++) {
    const item = _imageIndex[i];
    const isSvg = /\.svg($|[?#])/i.test(item.entry?.name || item.entry?.path || '');
    const fallbackW = sampleDecoded?.naturalWidth || _widthEstimate();
    const fallbackH = sampleDecoded?.naturalHeight || DEFAULT_ESTIMATED_HEIGHT;
    const defW = isSvg ? 1000 : fallbackW;
    const defH = isSvg ? 1000 : fallbackH;
    item.naturalHeight = item.naturalHeight || defH;
    item.naturalWidth = item.naturalWidth || defW;
  }
}

function _updateGrillAngles() {
  if (!_strip || !_viewportState) return;
  const grillAngle = _viewportState.getGrillAngle();
  _strip.style.setProperty('--grill-angle', grillAngle);
  _strip.style.setProperty('--slot-backdrop-angle', mirroredGrillAngle(grillAngle));
}

/** Zoom scale the column offsets were last built with. */
let _layoutScale = null;

function _flipY() {
  return _viewportState?.getFlipY() || 1;
}

function _slotTopY(imgIdx) {
  const offset = _layout.offsets[imgIdx];
  return _flipY() < 0 ? offset.bottom : offset.top;
}

function _slotBottomY(imgIdx) {
  const offset = _layout.offsets[imgIdx];
  return _flipY() < 0 ? offset.top : offset.bottom;
}

function _isBottomItem(imgIdx) {
  return imgIdx === (_flipY() < 0 ? 0 : _imageIndex.length - 1);
}

function _updateLayout(anchorImgIdxToHold = null, oldAnchorTop = 0) {
  _viewportProgram++;
  try {
  const scale = _viewportState?.getScale() || 1;
  _layoutScale = scale;
  const vpH = _viewport?.clientHeight || 800;
  const vw = _viewport?.clientWidth || 800;
  const oldTy = _viewportState?.getTy() || 0;
  const flipY = _flipY();
  const oldTotalH = _layout.totalHeight || 0;
  const oldMaxTy = Math.abs(oldTotalH * scale - vpH) / 2;
  const wasAtTop = oldTy >= oldMaxTy - 0.5;
  const wasAtBottom = oldTy <= -oldMaxTy + 0.5;

  _layout = computeColumnOffsets(_imageIndex, 1, seamOverlapForScale(scale));
  if (_viewportState) {
    const newTotalH = _layout.totalHeight || 0;
    const deltaTotalH = newTotalH - oldTotalH;
    const colH = newTotalH * scale;
    let targetTy = oldTy;

    if (colH <= vpH + 0.5) {
      targetTy = oldTy;
    } else if (_anchorHoldover !== null && _layout.offsets[_anchorHoldover]) {
      if (_anchorHoldoverAlignTop) {
        targetTy = computeTopAlignTy({
          slotTop: _slotTopY(_anchorHoldover),
          totalHeight: newTotalH,
          scale,
          viewportHeight: vpH,
          flipY,
        });
      } else {
        const isMiddle = 0 < _anchorHoldover && _anchorHoldover < _imageIndex.length - 1;
        if (isMiddle) {
          const centerSlotY = _layout.offsets[_anchorHoldover].top + _layout.offsets[_anchorHoldover].height / 2;
          targetTy = columnCenterTy(centerSlotY, newTotalH, scale, flipY);
        } else if (_isBottomItem(_anchorHoldover) && _imageIndex.length > 1) {
          targetTy = -Math.abs(colH - vpH) / 2;
        } else {
          const centerSlotY = _layout.offsets[_anchorHoldover].top + _layout.offsets[_anchorHoldover].height / 2;
          targetTy = columnCenterTy(centerSlotY, newTotalH, scale, flipY);
        }
      }
    } else if (anchorImgIdxToHold !== null && _layout.offsets[anchorImgIdxToHold]) {
      // End-pin re-pins snap the whole column. Gate them on quiet: replay
      // showed a top re-pin kicking ty mid-scroll when slot 1 decoded.
      const panning = performance.now() - _lastPanAt < 150;
      if (_imageIndex.length > 1 && wasAtTop && !wasAtBottom && !panning) {
        // View was end-pinned: re-pin the end instead of holding the anchor.
        targetTy = Math.abs(colH - vpH) / 2;
      } else if (_imageIndex.length > 1 && wasAtBottom && !wasAtTop && !panning) {
        targetTy = -Math.abs(colH - vpH) / 2;
      } else {
        const newAnchorTop = _slotTopY(anchorImgIdxToHold);
        const deltaAnchorTop = newAnchorTop - oldAnchorTop;
        targetTy = oldTy + (deltaTotalH / 2 - deltaAnchorTop) * scale * flipY;
      }
    }

    _viewportState.setDimensions(_layout.widestWidth, _layout.totalHeight, _viewportState.getTx(), targetTy);
    // Track what the viewport kept, not what was asked. Clamping inside
    // setDimensions would otherwise read back as a phantom manual pan that
    // clears the holdover and re-derives the anchor on the next pass.
    _lastTy = _viewportState.getTy();
    _lastAnchorTy = _lastTy;
    _strip.style.transform = _viewportState.getTransform();
    _strip.style.setProperty('--strip-width', `${_layout.widestWidth}px`);
    _updateGrillAngles();
  }
  _syncMountedSpacers();
  _positionSlotGrill();
  } finally {
    _viewportProgram--;
  }
}

function _onItemDecoded(imgIdx, nw, nh) {
  const item = _imageIndex[imgIdx];
  if (!item) return;
  const oldW = item.naturalWidth;
  const oldH = item.naturalHeight;
  // The anchor correction runs at flush time in _requestLayout, recomputed
  // from current state so a burst of decodes settles once, not once each.
  const wasEstimated = !item.decoded;

  const isSvg = /\.svg($|[?#])/i.test(item.entry?.name || item.entry?.path || '');
  const isIco = FsUtils.isIco(item.entry?.name || item.entry?.path || '');
  if (isSvg) {
    const isBrowserDefault = (nw === 150 && nh === 150) || (nw === 300 && nh === 150);
    const hasIntrinsic = nw > 0 && nh > 0 && !isBrowserDefault;
    if (!hasIntrinsic) {
      nw = 1000;
      nh = 1000;
    }
    // Animation status is unavailable on strip items without an async IPC
    // call per entry. Cap all SVGs at 2048px; animated SVGs in manhwa strips
    // are rare and 2048px is already bounded enough to avoid decode stalls.
    const maxEdge = 2048;
    if (nw > maxEdge || nh > maxEdge) {
      const s = Math.min(maxEdge / nw, maxEdge / nh);
      nw = Math.max(1, Math.round(nw * s));
      nh = Math.max(1, Math.round(nh * s));
    }
    // Slot drives display size via CSS height:100%. No per-img inline sizing.
  }

  item.naturalWidth = nw;
  item.naturalHeight = nh;
  item.decoded = true;

  // Running container max: any observed width beats the record so the
  // column only ever grows from real data. ICO row totals stay out;
  // measured svg dims count. Backend reports overwrite via the same rule.
  if (!isIco && nw > 0 && nw > (_trackedMaxWidth || 0)) {
    _trackedMaxWidth = nw;
    for (let i = 0; i < _imageIndex.length; i++) {
      const other = _imageIndex[i];
      if (other.decoded || i === imgIdx) continue;
      const name = other.entry?.name || other.entry?.path || '';
      if (/\.svg($|[?#])/i.test(name) || FsUtils.isIco(name)) continue;
      other.naturalWidth = _trackedMaxWidth;
      const otherSlot = _slots.get(i);
      if (otherSlot) _setSlotDimensions(otherSlot, _trackedMaxWidth);
    }
    if (_entryRefreshArmed && performance.now() - _lastPanAt >= 150) _entryRefreshPending = true;
  }

  if (wasEstimated && isIco && nh > 0) {
    for (let i = 0; i < _imageIndex.length; i++) {
      const other = _imageIndex[i];
      if (other.decoded || i === imgIdx || !FsUtils.isIco(other.entry?.name || other.entry?.path || '')) continue;
      other.naturalHeight = nh;
      const otherSlot = _slots.get(i);
      if (otherSlot) {
        _setSlotDimensions(otherSlot, undefined, nh);
      }
    }
  }

  const slot = _slots.get(imgIdx);
  if (slot) {
    _setSlotDimensions(slot, nw, nh);
    // Exact dims from here on: reveal the tinted backdrop with the image
    // instead of painting it at estimated size first. Loaded images cover
    // their slot fully, so the backdrop is only ever visible for undecided
    // slots, which stay neutral until this flag lands.
    slot.dataset.ready = 'true';
  }

  if (oldH !== nh || oldW !== nw) {
    if (isIco && (Core.getState()?.fitMode || _lastFitMode) !== 'none') {
      _fitRefreshPending = true;
    }
    if (_entryRefreshArmed) {
      const activelyPanning = performance.now() - _lastPanAt < 150;
      if (!activelyPanning) {
        if (_entryRefreshEntry) {
          const fit = Core.getState()?.fitMode || _lastFitMode;
          const targetAnchor = _entryAnchorImgIdx !== null ? _entryAnchorImgIdx : 0;
          if (imgIdx === targetAnchor) {
            _entryRefreshPending = true;
          } else if (!ENTRY_ACTIVE_FITS.includes(fit) && fit !== 'none' && nw > oldW && nw >= (_layout.widestWidth || 0)) {
            _entryRefreshPending = true;
          }
        } else {
          const widensColumn = nw > oldW && nw >= (_layout.widestWidth || 0);
          if (widensColumn || nh !== oldH) _entryRefreshPending = true;
        }
      }
    }
    _maybeOpenWidthGate();
    _requestLayout();
  }
}

function _computeVisibleRange() {
  if (!_viewportState || _imageIndex.length === 0 || !_layout.offsets || !_layout.offsets.length) {
    return { startIndex: -1, endIndex: -1, centerColY: 0 };
  }
  const scale = _viewportState.getScale() || 1;
  const ty = _viewportState.getTy() || 0;
  const vpH = _viewport?.clientHeight || 800;
  const centerColY = columnCenterY(_layout.totalHeight, scale, ty, _flipY());
  const halfVpH = vpH / (2 * scale);
  const visibleTopY = centerColY - halfVpH;
  const visibleBottomY = centerColY + halfVpH;

  const { startIndex, endIndex } = computeWindowRange(_layout.offsets, visibleTopY, visibleBottomY);
  return { startIndex, endIndex, centerColY };
}

/**
 * Span the group grill backdrop over the visible slots via custom properties.
 * Visible range never exceeds the viewport, so the painted layer stays small
 * on long chapters while covering exactly what is on screen.
 */
function _positionSlotGrill() {
  if (!_strip) return;
  const { startIndex, endIndex } = _computeVisibleRange();
  if (startIndex === -1 || endIndex === -1 || !_layout.offsets[startIndex] || !_layout.offsets[endIndex]) {
    _strip.style.setProperty('--slot-grill-top', '0px');
    _strip.style.setProperty('--slot-grill-height', '0px');
    return;
  }
  _strip.style.setProperty('--slot-grill-top', `${_layout.offsets[startIndex].top}px`);
  _strip.style.setProperty('--slot-grill-height', `${_layout.offsets[endIndex].bottom - _layout.offsets[startIndex].top}px`);
}


function _updateWindow() {
  if (!_strip || !_active || _imageIndex.length === 0 || !_viewportState) return;
  // No anchor (open_first_image off with a non-image selection): nothing
  // mounts or derives until the user picks an image.
  if (_anchorImgIdx < 0 && _anchorHoldover === null) return;

  const scale = _viewportState.getScale() || 1;
  const ty = _viewportState.getTy() || 0;
  const vpH = _viewport?.clientHeight || 800;

  const isFirstBuild = _lastTy === null;
  const deltaTy = isFirstBuild ? 0 : ty - _lastTy;
  _lastTy = ty;

  const isScaleChange = _lastScale !== null && Math.abs(scale - _lastScale) > 1e-9;
  const flipY = _flipY();
  const isFlipChange = _lastFlipY !== null && flipY !== _lastFlipY;
  _lastFlipY = flipY;
  if (isFlipChange) {
    _disarmEntryRefresh();
  }
  if (isFlipChange || (deltaTy !== 0 && _viewportProgram === 0 && !isScaleChange)) {
    _lastPanAt = performance.now();
    _anchorHoldover = null;
  }

  const isPanningDown = deltaTy * flipY < 0;
  const isPanningUp = deltaTy * flipY > 0;

  // Zooming in reframes the window: warm both sides regardless of direction.
  const zoomedIn = _lastScale !== null && scale > _lastScale + 1e-9;
  if (isScaleChange && _viewportProgram === 0) {
    _lastZoomAt = performance.now();
  }
  _lastScale = scale;
  const prefetchDir = zoomedIn ? 0 : isPanningDown ? 1 : isPanningUp ? -1 : 0;

  const centerColY = columnCenterY(_layout.totalHeight, scale, ty, flipY);

  const { startIndex: visStart, endIndex: visEnd } = _computeVisibleRange();
  const lastIdx = _imageIndex.length - 1;
  let anchor = findAnchorIndex(_layout.offsets, centerColY);
  if (anchor === -1) anchor = Math.max(0, Math.min(lastIdx, _anchorImgIdx));

  // Item-count buffer around the anchor, unioned with the visible range so
  // zoomed-out views with many small items on screen stay covered.
  let startIndex = Math.max(0, anchor - STRIP_BEHIND_COUNT);
  let endIndex = Math.min(lastIdx, anchor + STRIP_AHEAD_COUNT);
  if (visStart !== -1 && visEnd !== -1) {
    startIndex = Math.min(startIndex, visStart);
    endIndex = Math.max(endIndex, visEnd);
  }

  if (startIndex > endIndex) return;

  // Evict everything outside the buffer. Mounted nodes stay bounded by
  // BEHIND + AHEAD plus whatever is visibly on screen.
  for (const [imgIdx, node] of _mounted) {
    if (imgIdx < startIndex || imgIdx > endIndex) {
      if (_mountInFlight === imgIdx) _mountInFlight = -1;
      _mounted.delete(imgIdx);
      _liveSlots.delete(imgIdx);
      _liveTypes.delete(imgIdx);
      _detachStripNode(node);
      _releaseStripNode(node);
    }
  }
  for (const [imgIdx, slot] of _slots) {
    if (imgIdx < startIndex || imgIdx > endIndex) {
      _slots.delete(imgIdx);
      slot.remove();
      _releaseSlotNode(slot);
    }
  }
  for (const [imgIdx, node] of _prefetchedImages) {
    if (imgIdx < startIndex - PREFETCH_AHEAD_COUNT || imgIdx > endIndex + PREFETCH_AHEAD_COUNT) {
      _prefetchedImages.delete(imgIdx);
      _releaseStripNode(node);
    }
  }
  for (const [imgIdx, pre] of _prefetching) {
    if (imgIdx < startIndex - PREFETCH_AHEAD_COUNT || imgIdx > endIndex + PREFETCH_AHEAD_COUNT) {
      _prefetching.delete(imgIdx);
      pre.onload = null;
      pre.onerror = null;
      pre.removeAttribute('src');
    }
  }

  // Ensure slots are mounted for all items in the window [startIndex, endIndex].
  for (let i = startIndex; i <= endIndex; i++) {
    const item = _imageIndex[i];
    if (!item) continue;
    let slot = _slots.get(i);
    if (!slot) {
      slot = _acquireSlotNode(item, _imageIndex.length);
      _insertSlotOrdered(slot, i);
      _slots.set(i, slot);
    }
  }

  _updateSpacers(startIndex, endIndex);

  // Mount missing images inside [startIndex, endIndex]. Nodes mount only
  // with known dims: decoded prefetches append at once, everything else
  // decodes off-DOM through the sequential queue first, so images paint
  // once at the right size instead of stretching from the estimate.
  const state = Core.getState();
  const queued = new Set(_mountQueue.map((e) => e.imgIdx));
  if (_mountInFlight !== -1) queued.add(_mountInFlight);
  const newQueueEntries = [];
  for (let i = startIndex; i <= endIndex; i++) {
    const item = _imageIndex[i];
    if (_mounted.has(i) || queued.has(i)) continue;

    const slot = _slots.get(i);
    if (!slot) continue;

    // ICO items mount as a per-size row through the queue below. A
    // completed single-frame prefetch must not claim their slot.
    const entryName = item.entry?.name || item.entry?.path || '';
    const isIcoItem = FsUtils.isIco(entryName);

    if (_prefetchedImages.has(i)) {
      const node = _prefetchedImages.get(i);
      _prefetchedImages.delete(i);
      if (isIcoItem) {
        _releaseStripNode(node);
      } else {
        const dims = _probeDims(node);
        if (!item.decoded && dims) {
          _onItemDecoded(i, dims.w, dims.h);
        }
        _claimSlot(i, item, slot, node);
        continue;
      }
    }

    if (_prefetching.has(i)) {
      if (!isIcoItem) {
        const pre = _prefetching.get(i);
        const dims = _probeDims(pre);
        if (dims) {
          // Finished while off-DOM: take over, size the slot, then mount.
          _prefetching.delete(i);
          if (!item.decoded) {
            _onItemDecoded(i, dims.w, dims.h);
          }
          _claimSlot(i, item, slot, pre);
        }
        // Still loading: leave it off-DOM. Its load handler hands to
        // _prefetchedImages, and a later pass appends it with known dims.
        continue;
      }
      // ICO sizes resolve through the mount queue, not this single frame.
    }

    // Fresh: decode off-DOM through the sequential queue before mounting.
    newQueueEntries.push({ imgIdx: i, item, state });
  }

  // Rebuild queue: drop entries that mounted through another path, append
  // new ones, sort in travel direction. Quiet passes (decode flushes with
  // no pan delta) must not re-sort: they would flip a bottom-first scroll-up
  // queue back to top-first mid-travel.
  _mountQueue = _mountQueue.filter((e) => !_mounted.has(e.imgIdx));
  for (const e of newQueueEntries) _mountQueue.push(e);
  if (prefetchDir !== 0) {
    _sortMountQueue(anchor, prefetchDir);
  } else if (newQueueEntries.length > 0) {
    _sortMountQueue(anchor, 0);
  }
  _advanceMountQueue();

  // Prefetch always runs, including the first build: the mount loop above
  // only appends decoded nodes, so window items outside the visible range
  // and the ahead item depend on this pre-decode path from the first window.
  _prefetchAhead(startIndex, endIndex, prefetchDir, state, visStart, visEnd);

  // Backend warm still waits one update after activate or rebuild so the
  // visible images get full CPU on cold open instead of racing warm
  // extractions on huge files.
  if (!isFirstBuild) {
    // Warm Rust extraction for entries past the window. JS prefetch fetches
    // through quivit:// with no-store, so without this each ahead mount pays
    // full extraction on arrival. Keyed off the strip lead edge, not Core
    // index, which only moves on settle and lags scrolling by ~175ms.
    _warmBackendAhead(state, startIndex, endIndex, prefetchDir);
  }

  // Anchor follows view movement, not layout drift. Recompute only when the
  // view (ty, scale, flip, viewport height) moved; decode corrections alone keep it.
  // An explicit center request holds through decodes until zoom reframes.
  const anchorViewChanged = _lastAnchorTy === null || _lastAnchorScale === null || _lastAnchorVph === null ||
    ty !== _lastAnchorTy || scale !== _lastAnchorScale || vpH !== _lastAnchorVph || isFlipChange;
  let newAnchor = -1;
  if (_anchorHoldover !== null && Math.abs(scale - _anchorHoldoverScale) < 1e-4 && _layout.offsets[_anchorHoldover]) {
    newAnchor = _anchorHoldover;
  } else {
    if (_anchorHoldover !== null) _anchorHoldover = null;
    if (anchorViewChanged) {
      if (visStart !== -1 && visEnd !== -1) {
        // When the primary selection is visible in the window, hold it
        // during zoom or mode toggles instead of drifting to column center.
        // During user panning, the anchor must dynamically track viewport
        // center so the heartbeat follows the scrolled position.
        const primaryImgIdx = _listToImgIdx.get(Core.getState()?.index);
        const panning = isFlipChange || (_viewportProgram === 0 && !isScaleChange && (performance.now() - _lastPanAt < 150 || deltaTy !== 0));
        if (!panning && primaryImgIdx !== undefined && primaryImgIdx >= visStart && primaryImgIdx <= visEnd) {
          newAnchor = primaryImgIdx;
        } else if (visStart === visEnd) {
          newAnchor = visStart;
        } else {
          const candidate = findAnchorIndex(_layout.offsets, centerColY);
          const boundedCandidate = Math.max(visStart, Math.min(visEnd, candidate));
          if (panning || _visibleDecided(visStart, boundedCandidate)) {
            newAnchor = boundedCandidate;
          } else {
            // Estimate-built layout has no trustworthy center. Hold the anchor
            // instead of committing the middle file on the next settle.
            newAnchor = _anchorImgIdx;
          }
        }
      }
    } else {
      newAnchor = _anchorImgIdx;
    }
  }
  _lastAnchorTy = ty;
  _lastAnchorScale = scale;
  _lastAnchorVph = vpH;
  if (newAnchor !== -1 && newAnchor !== _anchorImgIdx) {
    _anchorImgIdx = newAnchor;
    _scheduleSettle();
  }
  // Heartbeat sync during hold and zoom. Repeat pan ticks and decode bursts
  // keep resetting the settle timer, so without this the panel never follows
  // until key-up or decode quiet. Zoom and fit steps reschedule the same
  // timer without touching pan recency, so they share the heartbeat.
  // Well below repeat rate; _syncAnchorToCore skips when nothing moved.
  const now = performance.now();
  const viewActive = now - _lastPanAt < 150 || now - _lastZoomAt < 150;
  if (viewActive && now - _lastHeartbeatAt >= STRIP_SYNC_HEARTBEAT_MS) {
    _lastHeartbeatAt = now;
    _syncAnchorToCore();
  }
  _positionSlotGrill();
  ManhwaAudio.syncPills();
}

/** Probe one video row off-DOM for metadata dims. Mirrors the image
 * prefetch below: completed probes wait in _prefetchedImages for the window
 * pass to claim, failures drop out and schedule a follow-up pass. */
function _prefetchVideo(i, item, state) {
  const pre = _acquireVideoNode();
  _prefetching.set(i, pre);
  pre.onloadedmetadata = () => {
    _prefetching.delete(i);
    if (!_active) {
      _releaseStripNode(pre);
      return;
    }
    const cur = _imageIndex[i];
    if (!cur || cur !== item) {
      _releaseStripNode(pre);
      return;
    }
    _prefetchedImages.set(i, pre);
    _trimPrefetchCache();
    if (!cur.decoded && pre.videoWidth > 0) {
      _onItemDecoded(i, pre.videoWidth, pre.videoHeight);
    }
    _requestLayout();
  };
  pre.onerror = () => {
    _prefetching.delete(i);
    if (_active) _requestLayout();
  };
  pre.src = _buildSrc(item.entry, state);
}

function _prefetchAhead(startIndex, endIndex, direction, state, visStart = -1, visEnd = -1) {
  const targets = [];
  // Window items outside the visible range must pre-decode off-DOM because
  // the mount loop no longer mounts them raw. Enqueue first for priority.
  // The pan path passes the already-computed visible range so a pan tick
  // does not rescan the full chapter for it.
  let visS = visStart;
  let visE = visEnd;
  if (visS === -1 || visE === -1) {
    const vis = _computeVisibleRange();
    visS = vis.startIndex;
    visE = vis.endIndex;
  }
  for (let i = startIndex; i <= endIndex; i++) {
    if (visS !== -1 && visE !== -1 && i >= visS && i <= visE) continue;
    targets.push(i);
  }
  if (direction >= 0) {
    for (let i = endIndex + 1; i <= endIndex + PREFETCH_AHEAD_COUNT && i < _imageIndex.length; i++) {
      targets.push(i);
    }
  }
  if (direction <= 0) {
    for (let i = startIndex - 1; i >= startIndex - PREFETCH_AHEAD_COUNT && i >= 0; i--) {
      targets.push(i);
    }
  }


  for (const i of targets) {
    if (_prefetching.size >= PREFETCH_CONCURRENT_MAX) break;
    const item = _imageIndex[i];
    if (!item || _mounted.has(i) || _prefetching.has(i) || _prefetchedImages.has(i) || _isDecodeQueued(i)) {
      continue;
    }
    if (item.kind === 'video') {
      _prefetchVideo(i, item, state);
      continue;
    }
    const pre = new Image();
    pre.crossOrigin = 'anonymous';
    pre.decoding = 'async';
    _prefetching.set(i, pre);
    pre.onload = async () => {
      if (_prefetching.get(i) === pre) _prefetching.delete(i);
      if (!_active) return;
      const cur = _imageIndex[i];
      if (cur !== item) return;
      // Pre-decode gate: force rasterization off-DOM so the node paints on
      // its first frame in the slot. A node that fails the gate drops out
      // and the follow-up pass retries it through the sequential worker.
      let gated = true;
      try {
        if (typeof pre.decode === 'function') await pre.decode();
      } catch {
        gated = false;
      }
      if (!_active) return;
      const stillCur = _imageIndex[i];
      if (stillCur !== item) return;
      if (gated) {
        _prefetchedImages.set(i, pre);
        _trimPrefetchCache();
        // Single-frame probes must not size ICO items. Their row total
        // lands through the mount queue; this would stick at one frame.
        const gatedIco = FsUtils.isIco(stillCur.entry?.name || stillCur.entry?.path || '');
        if (!stillCur.decoded && !gatedIco && pre.naturalWidth > 0) {
          _onItemDecoded(i, pre.naturalWidth, pre.naturalHeight);
        }
      }
      // Always follow up while active. Gate failures and already-decoded
      // hits schedule nothing above, so without this the slot sits blank
      // with no pass left to mount or retry it while idle.
      _requestLayout();
    };
    pre.onerror = () => {
      _prefetching.delete(i);
      if (_active) _requestLayout();
    };
    const isIco = FsUtils.isIco(item.entry.name || item.entry.path || '');
    if (isIco) {
      const key = _getIcoKey(item.entry, state);
      if (!_icoCache.has(key)) {
        _resolveIco(item.entry, state).then((sizes) => {
          if (_imageIndex[i] !== item || _prefetching.get(i) !== pre) return;
          if (sizes && sizes.length > 0) {
            _icoCache.set(key, sizes);
            if (!_active || !_prefetching.has(i)) return;
            pre.src = FsUtils.firstIcoSrc(sizes);
            if (typeof pre.decode === 'function') pre.decode().catch(() => {});
          }
        }).catch(() => {});
      } else {
        pre.src = FsUtils.firstIcoSrc(_icoCache.get(key));
        if (typeof pre.decode === 'function') pre.decode().catch(() => {});
      }
    } else {
      pre.src = _buildSrc(item.entry, state);
      if (typeof pre.decode === 'function') pre.decode().catch(() => {});
    }
  }
}

/**
 * Warm the Rust zip LRU for entries past the mount window. Direct invoke
 * with no debounce: FsUtils.prefetchAhead keys off Core index and lags
 * scrolling, this keys off the strip lead edge every window advance.
 */
function _warmBackendAhead(state, startIndex, endIndex, direction) {
  if (state.mode !== 'archive' || !state.archivePath) return;
  const last = _imageIndex.length - 1;
  const names = [];
  if (direction >= 0) {
    for (let i = endIndex + 1; i <= endIndex + BACKEND_WARM_AHEAD && i <= last; i++) {
      const item = _imageIndex[i];
      if (!item || !item.entry) continue;
      names.push(item.entry.name);
    }
  }
  if (direction <= 0) {
    for (let i = startIndex - 1; i >= startIndex - BACKEND_WARM_AHEAD && i >= 0; i--) {
      const item = _imageIndex[i];
      if (!item || !item.entry) continue;
      names.push(item.entry.name);
    }
  }
  if (names.length === 0) return;
  const key = `${state.archivePath}|${direction}|${names[0]}|${names[names.length - 1]}|${names.length}`;
  if (key === _lastBackendWarmKey) return;
  _lastBackendWarmKey = key;
  FsUtils.prefetchArchiveEntries(state.archivePath, names);
}

/** Sort queue entries top-first (ascending index).
 * The only exceptions are when scrolling up (direction < 0) or when on the
 * very bottom, which sort bottom-first so items fill from the bottom. */
function _sortMountQueue(anchor, direction) {
  const scale = _viewportState?.getScale() || 1;
  const colH = (_layout.totalHeight || 0) * scale;
  const vpH = _viewport?.clientHeight || 800;
  const maxTy = Math.abs(colH - vpH) / 2;
  const curTy = (_viewportState?.getTy() || 0) * _flipY();
  const isBottomPinned = colH > vpH && curTy <= -maxTy + 0.5;
  const atBottom = _imageIndex.length > 1 && (anchor === _imageIndex.length - 1 || isBottomPinned);

  if (direction < 0 || (direction === 0 && atBottom)) {
    _mountQueue.sort((a, b) => b.imgIdx - a.imgIdx);
    return;
  }
  _mountQueue.sort((a, b) => a.imgIdx - b.imgIdx);
}

/** Coalesce decode-driven corrections into one layout pass per frame.
 * Serial decodes each shifting the column reads as a staircase; one pass
 * per burst settles once. Slot styles stay synchronous in _onItemDecoded,
 * so only the model rebuild and anchor correction are deferred, and the
 * anchor is recomputed here from current state. */
function _requestLayout() {
  if (_layoutRaf) return;
  _layoutRaf = requestAnimationFrame(() => {
    _layoutRaf = null;
    if (!_active || !_viewportState || !_strip) return;
    const scale = _viewportState.getScale() || 1;
    const ty = _viewportState.getTy() || 0;
    const centerColY = columnCenterY(_layout.totalHeight, scale, ty, _flipY());
    const currentAnchor = findAnchorIndex(_layout.offsets, centerColY);
    const anchorToHold = _anchorHoldover !== null && _layout.offsets[_anchorHoldover]
      ? _anchorHoldover
      : (_anchorImgIdx >= 0 && _layout.offsets[_anchorImgIdx]
        ? _anchorImgIdx
        : (currentAnchor !== -1 ? currentAnchor : 0));
    const oldAnchorTop = _layout.offsets[anchorToHold] ? _slotTopY(anchorToHold) : 0;
    _updateLayout(anchorToHold, oldAnchorTop);
    if (_fitRefreshPending && _widthGateKey === null) {
      _fitRefreshPending = false;
      const fitRefreshEntry = _entryRefreshEntry && _entryAnchorImgIdx === _anchorImgIdx;
      _disarmEntryRefresh();
      _applyFitMode(Core.getState()?.fitMode || _lastFitMode, _anchorImgIdx, _anchorHoldoverAlignTop, fitRefreshEntry);
      if (_imageIndex.some((it) => !it.decoded) && performance.now() - _lastPanAt >= 150) {
        _armEntryRefresh(fitRefreshEntry);
      }
      return;
    }
    if (_entryRefreshPending && !_fitRefreshPending && _widthGateKey === null) {
      const fit = Core.getState()?.fitMode || _lastFitMode;
      const quiet = _lastPanAt < _entryRefreshArmedAt && _lastZoomAt < _entryRefreshArmedAt;
      const replayEntry = _entryRefreshEntry;
      _disarmEntryRefresh();
      if (quiet && fit && fit !== 'none') {
        _applyFitMode(fit, _anchorImgIdx, _anchorHoldoverAlignTop, replayEntry);
        const targetDecided = replayEntry
          ? (_imageIndex[_anchorImgIdx]?.decoded === true)
          : !_imageIndex.some((it) => !it.decoded);
        if (!targetDecided && performance.now() - _lastPanAt >= 150) {
          _armEntryRefresh(replayEntry);
        }
        return;
      }
    }
    _updateWindow();
    _scheduleSettle();
  });
}

/** True when every row in a visible range carries decoded dims. Center
 * derivation means nothing on estimates, so callers hold instead. */
function _visibleDecided(visStart, visEnd) {
  for (let i = visStart; i <= visEnd; i++) {
    if (!_imageIndex[i]?.decoded) return false;
  }
  return true;
}

/**
 * Silence mounted videos without tearing down. The overlay is up on an
 * unmapped selection, so nothing visible should sound. Matches legacy
 * clearing on non video picks. Resume on the way back out.
 */
function _pauseMountedVideos() {
  for (const [, node] of _mounted) {
    if (node.tagName === 'VIDEO') node.pause();
  }
}

function _resumeMountedVideos() {
  for (const [, node] of _mounted) {
    if (node.tagName === 'VIDEO' && node.paused) node.play().catch(() => {});
  }
}

/** Intrinsic dims of an off-DOM probe node, img or video. Null until known:
 * images need completion plus raster dims, videos only metadata dims. */
function _probeDims(node) {
  if (!node) return null;
  const w = node.naturalWidth || node.videoWidth || 0;
  const h = node.naturalHeight || node.videoHeight || 0;
  if (!(w > 0 && h > 0)) return null;
  if (node.tagName === 'VIDEO') return { w, h };
  if (!node.complete) return null;
  return { w, h };
}

/** True while an index awaits or undergoes queued off-DOM decode. */
function _isDecodeQueued(imgIdx) {
  if (_mountInFlight === imgIdx) return true;
  for (const e of _mountQueue) {
    if (e.imgIdx === imgIdx) return true;
  }
  return false;
}

/** Stamp, attach, and append a decoded node. The slot already carries exact
 * dims, so the node paints once at the right size in the same task. */
function _claimSlot(imgIdx, item, slot, node) {
  node.dataset.imgIdx = String(imgIdx);
  node.dataset.listIndex = String(item.listIndex);
  if (item?.kind === 'video') {
    node.onloadedmetadata = _handleStripVideoMetadata;
    node.onerror = _handleStripVideoError;
  } else {
    node.onload = _handleStripImgLoad;
    node.onerror = _handleStripImgError;
  }
  for (const old of Array.from(slot.querySelectorAll(':scope > img, :scope > video, :scope > .ico-container'))) {
    if (old === node) continue;
    _detachStripNode(old);
  }
  delete slot.dataset.ico;
  slot.appendChild(node);
  if (item?.kind === 'video') {
    node.preload = 'auto';
    node.play().catch(() => {});
    ManhwaAudio.attach(imgIdx, item, slot, node);
    _liveTypes.set(imgIdx, 'video');
    _liveSlots.add(imgIdx);
  } else if (item?.kind === 'svg' || item?.kind === 'image') {
    _classifyAnimatedSlot(imgIdx, item);
  }
  _mounted.set(imgIdx, node);
  if (item?.kind === 'video' && node.readyState < 2) {
    // Metadata only means dims, not pixels. Hold the retiring bridge frame
    // until this slot has a real frame, or an error decides it never will.
    // A handed-off node skips: the m->l bridge owns its own retirement.
    const release = () => {
      if (node.dataset.borrowedBridge !== 'true') _onSlotMounted?.(imgIdx, imgIdx === _anchorImgIdx);
    };
    node.addEventListener('loadeddata', release, { once: true });
    node.addEventListener('error', release, { once: true });
  } else {
    _onSlotMounted?.(imgIdx, imgIdx === _anchorImgIdx);
  }
}

/** Mount a node whose decode failed. Error UI plus estimated sizing.
 * The slot is sized before the node enters DOM, same as the happy path. */
function _mountFailed(imgIdx, item, slot, img) {
  // No failure UI by policy: the slot keeps its estimate and stays imageless.
  _onItemDecoded(imgIdx, item.naturalWidth || _widthEstimate(), item.naturalHeight || DEFAULT_ESTIMATED_HEIGHT);
  _claimSlot(imgIdx, item, slot, img);
}

/** Mount one queued video row off-DOM, then append it with metadata dims.
 * One at a time, in scroll order, sharing _mountInFlight with images. */
function _advanceVideoMount(entry) {
  const pre = _acquireVideoNode();
  const drop = () => {
    if (_mountInFlight === entry.imgIdx && _imageIndex[entry.imgIdx] === entry.item) _mountInFlight = -1;
    _releaseStripNode(pre);
    if (_mountInFlight === -1) _advanceMountQueue();
  };
  const fail = () => {
    const idx = entry.imgIdx;
    _mountInFlight = -1;
    const cur = _imageIndex[idx];
    const slot = _slots.get(idx);
    if (_active && cur && cur === entry.item && slot && !_mounted.has(idx)) {
      _mountFailed(idx, cur, slot, pre);
    } else {
      _releaseStripNode(pre);
    }
    _advanceMountQueue();
  };
  pre.onloadedmetadata = () => {
    if (_mountInFlight !== entry.imgIdx || !_active) {
      drop();
      return;
    }
    const cur = _imageIndex[entry.imgIdx];
    if (!cur || cur !== entry.item) {
      drop();
      return;
    }
    const now = _imageIndex[entry.imgIdx];
    if (!now || now !== entry.item || _mounted.has(entry.imgIdx)) {
      drop();
      return;
    }
    if (!(pre.videoWidth > 0)) {
      fail();
      return;
    }
    const slot = _slots.get(entry.imgIdx);
    if (!slot) {
      drop();
      return;
    }
    _mountInFlight = -1;
    _onItemDecoded(entry.imgIdx, pre.videoWidth, pre.videoHeight);
    _claimSlot(entry.imgIdx, now, slot, pre);
    _advanceMountQueue();
  };
  pre.onerror = () => {
    if (_mountInFlight !== entry.imgIdx) {
      drop();
      return;
    }
    fail();
  };
  pre.src = _buildSrc(entry.item.entry, entry.state);
}

/** Decode the next queued entry off-DOM, then mount it with known dims.
 * One at a time, in scroll order. The slot is resized first in the same
 * task as the append, so the mounted node never paints at estimated size. */
function _advanceMountQueue() {
  if (_mountInFlight !== -1) return;
  while (_mountQueue.length > 0) {
    const entry = _mountQueue.shift();
    if (!_active) break;
    if (_mounted.has(entry.imgIdx)) continue;
    const item = _imageIndex[entry.imgIdx];
    if (!item || item !== entry.item) continue;

    _mountInFlight = entry.imgIdx;
    if (item.kind === 'video') {
      _advanceVideoMount(entry);
      return;
    }
    const pre = new Image();
    pre.crossOrigin = 'anonymous';
    pre.decoding = 'async';

    const drop = () => {
      // Only reset if this flight still owns _mountInFlight. Stale decodes
      // from a previous container must not clobber a newer flight.
      if (_mountInFlight === entry.imgIdx && _imageIndex[entry.imgIdx] === entry.item) _mountInFlight = -1;
      _releaseNode(pre);
      if (_mountInFlight === -1) _advanceMountQueue();
    };
    const fail = () => {
      const idx = entry.imgIdx;
      _mountInFlight = -1;
      const cur = _imageIndex[idx];
      const slot = _slots.get(idx);
      if (_active && cur && cur === entry.item && slot && !_mounted.has(idx)) {
        _mountFailed(idx, cur, slot, pre);
      } else {
        _releaseNode(pre);
      }
      _advanceMountQueue();
    };

    pre.onload = async () => {
      if (_mountInFlight !== entry.imgIdx || !_active) {
        drop();
        return;
      }
      const cur = _imageIndex[entry.imgIdx];
      if (!cur || cur !== entry.item) {
        drop();
        return;
      }
      // Rasterize off-DOM so the node paints on its first frame in the slot.
      try {
        if (typeof pre.decode === 'function') await pre.decode();
      } catch {
        // Dims below still size the slot correctly.
      }
      if (_mountInFlight !== entry.imgIdx || !_active) {
        drop();
        return;
      }
      const now = _imageIndex[entry.imgIdx];
      if (!now || now !== entry.item || _mounted.has(entry.imgIdx)) {
        drop();
        return;
      }
      if (!(pre.naturalWidth > 0)) {
        fail();
        return;
      }
      const slot = _slots.get(entry.imgIdx);
      if (!slot) {
        drop();
        return;
      }
      _mountInFlight = -1;
      _onItemDecoded(entry.imgIdx, pre.naturalWidth, pre.naturalHeight);
      _claimSlot(entry.imgIdx, now, slot, pre);
      _advanceMountQueue();
    };
    pre.onerror = () => {
      if (_mountInFlight !== entry.imgIdx) {
        drop();
        return;
      }
      fail();
    };

    const entryName = entry.item.entry.name || entry.item.entry.path || '';
    if (FsUtils.isIco(entryName)) {
      const key = _getIcoKey(entry.item.entry, entry.state);
      let cached = _icoCache.get(key);
      if (!cached && entry.item.listIndex === entry.state.index && Array.isArray(entry.state.src) && entry.state.src.length > 0) {
        cached = entry.state.src;
        _icoCache.set(key, cached);
      }
      if (cached && cached.length > 0) {
        _releaseNode(pre);
        const total = FsUtils.icoSourcesTotal(cached);
        _mountInFlight = -1;
        const slot = _slots.get(entry.imgIdx);
        if (slot && _active && !_mounted.has(entry.imgIdx)) {
          _onItemDecoded(entry.imgIdx, total ? total.width : cached[0].width, total ? total.height : cached[0].height);
          _claimIcoSlot(entry.imgIdx, entry.item, slot, cached);
        }
        _advanceMountQueue();
      } else {
        _resolveIco(entry.item.entry, entry.state).then((sizes) => {
          if (_mountInFlight !== entry.imgIdx || _imageIndex[entry.imgIdx] !== entry.item) {
            _releaseNode(pre);
            return;
          }
          if (sizes && sizes.length > 0) {
            _icoCache.set(key, sizes);
            if (!_active || _mountInFlight !== entry.imgIdx) {
              _releaseNode(pre);
              _advanceMountQueue();
              return;
            }
            _releaseNode(pre);
            const total = FsUtils.icoSourcesTotal(sizes);
            _mountInFlight = -1;
            const slot = _slots.get(entry.imgIdx);
            if (slot && _active && !_mounted.has(entry.imgIdx)) {
              _onItemDecoded(entry.imgIdx, total ? total.width : sizes[0].width, total ? total.height : sizes[0].height);
              _claimIcoSlot(entry.imgIdx, entry.item, slot, sizes);
            }
            _advanceMountQueue();
          } else {
            _mountInFlight = -1;
            fail();
          }
        }).catch(() => {
          if (_mountInFlight !== entry.imgIdx || _imageIndex[entry.imgIdx] !== entry.item) {
            _releaseNode(pre);
            return;
          }
          _mountInFlight = -1;
          fail();
        });
      }
    } else {
      pre.src = _buildSrc(entry.item.entry, entry.state);
    }
    return;
  }
}

function _resetMountQueue() {
  _mountQueue = [];
  _mountInFlight = -1;
  if (_layoutRaf) {
    cancelAnimationFrame(_layoutRaf);
    _layoutRaf = null;
  }
}

function _scheduleSettle() {  if (_settleTimer) clearTimeout(_settleTimer);
  _settleTimer = setTimeout(() => {
    _settleTimer = null;
    _syncAnchorToCore();
  }, 100);
}

/** Last selection and visible range pushed out; settle stays quiet otherwise. */
let _lastSyncedListIndex = null;
let _lastVisSig = null;

function _syncAnchorToCore() {
  const hadHoldover = _anchorHoldover !== null;
  const { startIndex, endIndex } = _computeVisibleRange();
  if (_anchorHoldover !== null) {
    if (startIndex !== -1 && endIndex !== -1) {
      _anchorImgIdx = Math.max(startIndex, Math.min(endIndex, _anchorHoldover));
    }
  }
  const anchorItem = _imageIndex[_anchorImgIdx];
  if (!anchorItem) return;
  const liveIndex = Core.getState().index;
  // Cleared selection keeps the N/A placeholders from Statusbar.update.
  // Anchor data paints only while something is actually selected.
  if (liveIndex >= 0) {
    const scale = _viewportState?.getScale() || 0;
    const w = anchorItem.naturalWidth || 0;
    const h = anchorItem.naturalHeight || 0;
    // Scale 1 reads 100%. Updates even when selection is unchanged (zoom).
    Statusbar.setImage({
      filename: anchorItem.entry?.name || '',
      dims: anchorItem.decoded && w > 0 && h > 0 ? `${w} × ${h}` : undefined,
      zoom: scale || undefined,
    });
  }
  const visSig = startIndex === -1 ? '' : `${startIndex}-${endIndex}`;
  const anchorChanged = anchorItem.listIndex !== _lastSyncedListIndex;
  const selectionNeedsSync = anchorItem.listIndex !== liveIndex;
  const visChanged = visSig !== _lastVisSig;
  _lastSyncedListIndex = anchorItem.listIndex;
  _lastVisSig = visSig;
  if (!hadHoldover && !anchorChanged && !selectionNeedsSync && !visChanged) return;
  // Never drag Core back onto a nearby row while an unmapped entry
  // (folder edge) stays deliberately highlighted. A cleared selection
  // (-1) is not deliberate: moving the strip reselects like legacy nav.
  const liveMapped = _listToImgIdx.has(liveIndex);
  if ((anchorChanged || selectionNeedsSync || hadHoldover) && (liveMapped || liveIndex < 0)) {
    _anchorUpdateInProgress = true;
    Core.selectIndex(anchorItem.listIndex);
    _anchorUpdateInProgress = false;
  }
  window.dispatchEvent(new CustomEvent('quivit-manhwa-settle'));
}

/** True while the strip sits pinned at the very top. A further upward pan
 * has nowhere to go in the viewport, so callers hand it to the file list. */
export function isStripAtTop() {
  if (!_active || !_viewportState) return false;
  const scale = _viewportState.getScale() || 1;
  const colH = (_layout.totalHeight || 0) * scale;
  const vpH = _viewport?.clientHeight || 800;
  if (colH <= vpH + 0.5) return true;
  const maxTy = Math.abs(colH - vpH) / 2;
  return _viewportState.getTy() >= maxTy - 0.5;
}

export function getVisibleImageIndices() {
  if (!_active) return [];
  const { startIndex, endIndex } = _computeVisibleRange();
  if (startIndex === -1 || endIndex === -1) return [];

  const listIndices = [];
  for (let i = startIndex; i <= endIndex; i++) {
    const item = _imageIndex[i];
    if (item && item.listIndex != null) {
      listIndices.push(item.listIndex);
    }
  }
  return listIndices;
}

/** Fit modes that latch to top or bottom when a column end is highlighted. */
const LATCH_FIT_MODES = ['none', 'width', 'width-if-larger', 'height', 'height-if-larger', 'window', 'window-if-larger'];
const STRIP_TOP_ALIGN_FITS = ['width', 'width-if-larger'];

/** Height-family fits clamp to the active image on entry instead of fitting
 * the whole column. The user looks at one image when the strip opens. */
const ENTRY_ACTIVE_FITS = ['height', 'height-if-larger', 'window', 'window-if-larger'];

/** Centralize directory entry fit scale resolution.
 * Behavior 2 (active item entry) sizes height/window families against the
 * targeted image; width/none always use the whole column (Behavior 1).
 * Callers keep viewport pan and alignment separate. */
function _resolveStripFitScale(fitMode, isEntryActiveImage, anchorIdx) {
  const vw = _viewport?.clientWidth || 800;
  const vh = _viewport?.clientHeight || 800;
  let maxW;
  let rawSumH;
  let itemCount;
  const idx = (anchorIdx !== null && anchorIdx !== undefined) ? anchorIdx : 0;
  if (isEntryActiveImage && ENTRY_ACTIVE_FITS.includes(fitMode)) {
    const item = _imageIndex[idx] || _imageIndex[0];
    maxW = item?.naturalWidth || _widthEstimate();
    rawSumH = item?.naturalHeight || DEFAULT_ESTIMATED_HEIGHT;
    itemCount = 1;
  } else {
    maxW = (_layout.widestWidth && _layout.widestWidth > 0) ? _layout.widestWidth : _widthEstimate();
    rawSumH = 0;
    for (let i = 0; i < _imageIndex.length; i++) {
      const item = _imageIndex[i];
      rawSumH += typeof item === 'number' ? item : ((item && (item.naturalHeight ?? item.height)) || DEFAULT_ESTIMATED_HEIGHT);
    }
    itemCount = _imageIndex.length;
  }
  return computeStripFitScale({
    fitMode,
    vw,
    vh,
    maxW,
    rawSumH,
    itemCount,
  });
}

function _disarmEntryRefresh() {
  _entryRefreshArmed = false;
  _entryRefreshArmedAt = 0;
  _entryRefreshPending = false;
}

/** Arm the one-shot entry refit after an entry fit. Timestamped after the
 * entry zoom and pan so their own view changes never trip the quiet guard.
 * Directory opens arm fresh-open semantics, toggles arm legacy replay.
 * The entry flag and anchor stay sticky past disarm so late ICO-dimension
 * refits replay the fit that established the current scale. */
let _entryAnchorImgIdx = null;
function _armEntryRefresh(entry) {
  _entryRefreshPending = false;
  _entryRefreshEntry = !!entry;
  _entryAnchorImgIdx = _anchorImgIdx;
  if (!_active || !_lastFitMode || _lastFitMode === 'none') {
    _entryRefreshArmed = false;
    return;
  }
  _entryRefreshArmed = true;
  _entryRefreshArmedAt = performance.now();
}

/** Which column end is highlighted, primary or secondary. Strict: only a
 * highlight on the first or last image counts, never proximity. */
function _firstLastEdge() {
  const total = _imageIndex.length;
  if (total === 0) return 'neither';
  const rawPrimary = _listToImgIdx.get(Core.getState()?.index);
  const primary = (rawPrimary !== undefined && rawPrimary >= 0) ? rawPrimary : _anchorImgIdx;
  const isMiddle = primary !== null && primary > 0 && primary < total - 1;
  if (total <= 3 && isMiddle) {
    return 'neither';
  }
  const { startIndex, endIndex } = _computeVisibleRange();
  return firstLastHighlight({
    primary: primary ?? -1,
    visStart: startIndex,
    visEnd: endIndex,
    total,
  });
}

/** Resolve the opening anchor. Honors open_first_image off: an index with
 * no image mapping holds no anchor (-1), leaving the drop overlay up
 * instead of forcing the first image. */
function _resolveOpenAnchor(state) {
  const mapped = _listToImgIdx.get(state.index);
  if (mapped !== undefined) return mapped;
  const openFirst = state.config?.frontend_data?.open_first_image === true;
  if (openFirst && _imageIndex.length > 0) return 0;
  return -1;
}

/** One-shot anchor request from explicit navigation, honored over re-derivation. */
let _anchorHoldover = null;
let _anchorHoldoverScale = 1;
let _anchorHoldoverAlignTop = true;
/** Nonzero while this module drives the viewport itself (fit, layout).
 * Nested window updates must not read our own zoomTo/panTo/setDimensions
 * as a manual pan that clears the holdover just set. */
let _viewportProgram = 0;
/** View params the anchor was last derived from; layout-only changes keep it. */
let _lastAnchorTy = null;
let _lastAnchorScale = null;
let _lastAnchorVph = null;

function _applyFitMode(mode, targetImgIdx = null, alignTop = false, entry = false) {
  if (!_active || !_viewportState || !_viewport || _imageIndex.length === 0) return;
  // Gated entry: fits wait for first reported dims. The gate finish runs
  // the entry fit itself once widths are real.
  if (_widthGateKey !== null) return;
  _viewportProgram++;
  try {
  const fitMode = mode || Core.getState()?.fitMode || 'none';

  // Decide first/last alignment on the highlighted state, before the zoom
  // below moves the visible window.
  if (targetImgIdx === null && LATCH_FIT_MODES.includes(fitMode)) {
    const edge = _firstLastEdge();
    if (edge === 'first' && _layout.offsets[0]) {
      targetImgIdx = 0;
      alignTop = _flipY() > 0;
    } else if (edge === 'last' && _layout.offsets[_imageIndex.length - 1]) {
      targetImgIdx = _imageIndex.length - 1;
      alignTop = _flipY() < 0;
    }
  }

  // Entry has no meaningful visible range yet (leftover single-image view),
  // so only the primary selection counts here. Fit-key presses above use
  // the full highlight check with secondaries.
  if (entry && LATCH_FIT_MODES.includes(fitMode)) {
    const total = _imageIndex.length;
    const primary = _listToImgIdx.get(Core.getState()?.index);
    if (total > 1 && primary === 0 && _layout.offsets[0]) {
      targetImgIdx = 0;
      alignTop = _flipY() > 0;
    } else if (total > 1 && primary === total - 1 && _layout.offsets[total - 1]) {
      targetImgIdx = total - 1;
      alignTop = _flipY() < 0;
    }
  }

  const vw = _viewport.clientWidth || 800;
  const vh = _viewport.clientHeight || 800;

  const anchorIdxForEntry = targetImgIdx !== null ? targetImgIdx : _anchorImgIdx;
  if (anchorIdxForEntry >= 0 && _imageIndex[anchorIdxForEntry]) {
    const item = _imageIndex[anchorIdxForEntry];
    if (!item.naturalWidth || !item.naturalHeight) {
      const coreState = Core.getState();
      const knownW = coreState?.naturalWidth || (_viewportState?.getNaturalW?.() || 0);
      const knownH = coreState?.naturalHeight || (_viewportState?.getNaturalH?.() || 0);
      if (knownW > 0 && knownH > 0) {
        item.naturalWidth = knownW;
        item.naturalHeight = knownH;
        item.decoded = true;

        _updateLayout();
      }
    }
  }

  const targetScale = _resolveStripFitScale(fitMode, entry, anchorIdxForEntry);

  const anchorIdx = targetImgIdx !== null ? targetImgIdx : _anchorImgIdx;
  if (!entry && alignTop && anchorIdx > 0 && _layout.offsets[anchorIdx]) {
    const slotH = _layout.offsets[anchorIdx].height * targetScale;
    if (slotH <= vh) {
      alignTop = false;
    }
  }

  const colH = (_layout.totalHeight || 0) * targetScale;
  const colFits = colH <= vh + 0.5 || _imageIndex.length <= 1;
  if (entry && colFits) {
    alignTop = false;
  }

  // Normal width/1:1 fit press while reading mid-column: keep the vertical
  // row, center horizontally, and hold no anchor so later layout passes do
  // not re-pin toward a slot center.
  const preserveReadingRow = !entry && targetImgIdx === null &&
    ['width', 'width-if-larger', 'none'].includes(fitMode) &&
    _firstLastEdge() === 'neither';
  _anchorHoldover = preserveReadingRow ? null : (anchorIdx >= 0 ? anchorIdx : null);
  _anchorHoldoverScale = targetScale;
  _anchorHoldoverAlignTop = !!alignTop;
  if (targetImgIdx !== null) {
    _anchorImgIdx = targetImgIdx;
    // Late fit refreshes must preserve a selected folder or archive.
    const liveIndex = Core.getState().index;
    if (_imageIndex[targetImgIdx] && (liveIndex < 0 || _listToImgIdx.has(liveIndex))) {
      _anchorUpdateInProgress = true;
      Core.selectIndex(_imageIndex[targetImgIdx].listIndex);
      _anchorUpdateInProgress = false;
    }
  }

  const preScale = _viewportState.getScale() || 1;
  const centerColY = columnCenterY(_layout.totalHeight, preScale, _viewportState.getTy(), _flipY());
  const vpRect = _viewport.getBoundingClientRect();
  _viewportState.zoomTo(targetScale, vpRect.left + vw / 2, vpRect.top + vh / 2);

  const settledColH = (_layout.totalHeight || 0) * targetScale;
  const settledColFits = settledColH <= vh + 0.5 || _imageIndex.length <= 1;

  if (targetImgIdx !== null) {
    if (alignTop) {
      if (!settledColFits && _layout.offsets[targetImgIdx]) {
        _topAlignColumnY(_slotTopY(targetImgIdx), 0);
      } else {
        _centerColumnY((_layout.totalHeight || 0) / 2, 0);
      }
    } else {
      if (!settledColFits && _isBottomItem(targetImgIdx) && _imageIndex.length > 1) {
        _bottomAlignColumnY(_slotBottomY(targetImgIdx), 0);
      } else if (_layout.offsets[targetImgIdx]) {
        _centerColumnY(_layout.offsets[targetImgIdx].top + _layout.offsets[targetImgIdx].height / 2, 0);
      } else {
        _centerColumnY((_layout.totalHeight || 0) / 2, 0);
      }
    }
  } else if (settledColH <= vh + 0.5) {
    const isMiddle = 0 < _anchorImgIdx && _anchorImgIdx < _imageIndex.length - 1;
    if (_imageIndex.length <= 2 || isMiddle || settledColFits) {
      const idx = _anchorImgIdx >= 0 && _layout.offsets[_anchorImgIdx] ? _anchorImgIdx : 0;
      if (_layout.offsets[idx]) {
        _centerColumnY(_layout.offsets[idx].top + _layout.offsets[idx].height / 2, 0);
      } else {
        _centerColumnY((_layout.totalHeight || 0) / 2, 0);
      }
    } else {
      _centerColumnY((_layout.totalHeight || 0) / 2, 0);
    }
  } else if (preserveReadingRow) {
    _viewportState.panTo(0, columnCenterTy(centerColY, _layout.totalHeight, targetScale, _flipY()));
    _lastTy = _viewportState.getTy();
    _lastAnchorTy = _lastTy;
  } else {
    _lastTy = _viewportState.getTy();
    _lastAnchorTy = _lastTy;
    _viewportState.panTo(0, _lastTy);
  }

  _strip.style.transform = _viewportState.getTransform();
  _strip.style.setProperty('--zoom-scale', targetScale);
  _updateGrillAngles();
  _updateWindow();
  if (targetImgIdx !== null) {
    _syncAnchorToCore();
  }
  _scheduleSettle();
  } finally {
    _viewportProgram--;
  }
}

function _selectShortColumnAnchor(mapped) {
  _viewportProgram++;
  try {
    _anchorHoldover = null;
    _anchorImgIdx = mapped;
    _syncAnchorToCore();
    if (_widthGateKey === null) {
      _updateWindow();
      _scheduleSettle();
    }
  } finally {
    _viewportProgram--;
  }
}

export function alignListItemTop(listIndex) {
  if (!_active || !_viewportState) return false;
  const mapped = _listToImgIdx.get(listIndex);
  if (mapped === undefined || !_layout.offsets[mapped]) return false;
  const scale = _viewportState.getScale() || 1;
  const vh = _viewport?.clientHeight || 800;
  const colH = (_layout.totalHeight || 0) * scale;
  if (colH <= vh + 0.5) {
    _selectShortColumnAnchor(mapped);
    return true;
  }
  _viewportProgram++;
  try {
    _anchorImgIdx = mapped;
    _anchorHoldover = mapped;
    _anchorHoldoverAlignTop = true;
    _anchorHoldoverScale = scale;

    _topAlignColumnY(_slotTopY(mapped));

    _strip.style.transform = _viewportState.getTransform();
    _updateGrillAngles();
    _updateWindow();
    _syncAnchorToCore();
    _scheduleSettle();
    return true;
  } finally {
    _viewportProgram--;
  }
}

export function alignListItemBottom(listIndex) {
  if (!_active || !_viewportState) return false;
  const mapped = _listToImgIdx.get(listIndex);
  if (mapped === undefined || !_layout.offsets[mapped]) return false;
  const scale = _viewportState.getScale() || 1;
  const vh = _viewport?.clientHeight || 800;
  const colH = (_layout.totalHeight || 0) * scale;
  if (colH <= vh + 0.5) {
    _selectShortColumnAnchor(mapped);
    return true;
  }
  _viewportProgram++;
  try {
    _anchorImgIdx = mapped;
    _anchorHoldover = mapped;
    _anchorHoldoverAlignTop = false;
    _anchorHoldoverScale = scale;

    _bottomAlignColumnY(_slotBottomY(mapped));

    _strip.style.transform = _viewportState.getTransform();
    _updateGrillAngles();
    _updateWindow();
    _syncAnchorToCore();
    _scheduleSettle();
    return true;
  } finally {
    _viewportProgram--;
  }
}

export function centerListItem(listIndex) {
  if (!_active || !_viewportState) return false;
  const mapped = _listToImgIdx.get(listIndex);
  if (mapped === undefined || !_layout.offsets[mapped]) return false;
  const scale = _viewportState.getScale() || 1;
  const vh = _viewport?.clientHeight || 800;
  const colH = (_layout.totalHeight || 0) * scale;
  if (colH <= vh + 0.5) {
    _selectShortColumnAnchor(mapped);
    return true;
  }
  _viewportProgram++;
  try {
    _anchorImgIdx = mapped;
    _anchorHoldover = mapped;
    _anchorHoldoverAlignTop = false;
    _anchorHoldoverScale = scale;

    const curTx = _viewportState.getTx();
    const isMiddle = 0 < mapped && mapped < _imageIndex.length - 1;
    if (_imageIndex.length <= 2 || isMiddle) {
      if (_layout.offsets[mapped]) {
        _centerColumnY(_layout.offsets[mapped].top + _layout.offsets[mapped].height / 2);
      }
    } else if (_isBottomItem(mapped) && _imageIndex.length > 1) {
      const targetTy = -Math.abs(colH - vh) / 2;
      _lastTy = targetTy;
      _lastAnchorTy = targetTy;
      _viewportState.panTo(curTx, targetTy);
    } else if (colH <= vh) {
      const targetTy = Math.abs(colH - vh) / 2;
      _lastTy = targetTy;
      _lastAnchorTy = targetTy;
      _viewportState.panTo(curTx, targetTy);
    } else if (_layout.offsets[mapped]) {
      _centerColumnY(_layout.offsets[mapped].top + _layout.offsets[mapped].height / 2);
    }

    _strip.style.transform = _viewportState.getTransform();
    _updateGrillAngles();
    _updateWindow();
    _syncAnchorToCore();
    _scheduleSettle();
    return true;
  } finally {
    _viewportProgram--;
  }
}

/** Zoom to exactScale while keeping the current anchor and Y position.
 * Called from Viewer.setZoom when the strip is active so reset (X) does
 * not jump to the column center. */
export function resetZoom(exactScale) {
  if (!_active || !_viewportState || !_viewport) return false;
  _viewportProgram++;
  try {
    const vw = _viewport.clientWidth || 800;
    const vh = _viewport.clientHeight || 800;

    let targetImgIdx = null;
    let alignTop = _anchorHoldoverAlignTop;

    const edge = _firstLastEdge();
    if (edge === 'neither') {
      // Normal reading: keep the column content under the viewport center
      // fixed across the scale change. Raw ty is scale-relative and clamps
      // wildly on far zoom jumps, so anchor in column coordinates instead.
      // No holdover, no Core selection change, no slot re-pinning.
      const holdScale = _viewportState.getScale() || 1;
      const holdTx = _viewportState.getTx();
      const holdCenterY = columnCenterY(_layout.totalHeight, holdScale, _viewportState.getTy(), _flipY());
      _anchorHoldover = null;
      _viewportState.resetZoomOnly(exactScale);
      const settledScale = _viewportState.getScale() || 1;
      const resetColH = (_layout.totalHeight || 0) * settledScale;
      if (resetColH <= vh + 0.5) {
        _viewportState.panTo(holdTx, 0);
      } else {
        _viewportState.panTo(holdTx, columnCenterTy(holdCenterY, _layout.totalHeight, settledScale, _flipY()));
      }
      _lastTy = _viewportState.getTy();
      _lastAnchorTy = _lastTy;
      _strip.style.transform = _viewportState.getTransform();
      _strip.style.setProperty('--zoom-scale', exactScale);
      _updateGrillAngles();
      _updateWindow();
      _scheduleSettle();
      return true;
    }
    if (edge === 'first' && _layout.offsets[0]) {
      targetImgIdx = 0;
      alignTop = _flipY() > 0;
    } else if (edge === 'last' && _layout.offsets[_imageIndex.length - 1]) {
      targetImgIdx = _imageIndex.length - 1;
      alignTop = _flipY() < 0;
    }

    const anchorIdx = targetImgIdx !== null ? targetImgIdx : (_anchorImgIdx >= 0 ? _anchorImgIdx : null);
    _anchorHoldover = anchorIdx;
    _anchorHoldoverScale = exactScale;
    _anchorHoldoverAlignTop = !!alignTop;
    if (targetImgIdx !== null) {
      _anchorImgIdx = targetImgIdx;
      if (_imageIndex[targetImgIdx]) {
        _anchorUpdateInProgress = true;
        Core.selectIndex(_imageIndex[targetImgIdx].listIndex);
        _anchorUpdateInProgress = false;
      }
    }

    const vpRect = _viewport.getBoundingClientRect();
    _viewportState.zoomTo(exactScale, vpRect.left + vw / 2, vpRect.top + vh / 2);

    // Re-pin the anchor at its current offset so ty stays stable.
    if (_anchorHoldover !== null && _layout.offsets[_anchorHoldover]) {
      const colH = (_layout.totalHeight || 0) * exactScale;
      const colFits = colH <= vh + 0.5;
      if (colFits) {
        _centerColumnY((_layout.totalHeight || 0) / 2, 0);
      } else if (_anchorHoldoverAlignTop) {
        _topAlignColumnY(_slotTopY(_anchorHoldover), 0);
      } else {
        const isMiddle = 0 < _anchorHoldover && _anchorHoldover < _imageIndex.length - 1;
        if (isMiddle) {
          _centerColumnY(_layout.offsets[_anchorHoldover].top + _layout.offsets[_anchorHoldover].height / 2, 0);
        } else if (_isBottomItem(_anchorHoldover) && _imageIndex.length > 1) {
          _bottomAlignColumnY(_slotBottomY(_anchorHoldover), 0);
        } else {
          _centerColumnY(_layout.offsets[_anchorHoldover].top + _layout.offsets[_anchorHoldover].height / 2, 0);
        }
      }
    }

    _strip.style.transform = _viewportState.getTransform();
    _strip.style.setProperty('--zoom-scale', exactScale);
    _updateGrillAngles();
    _updateWindow();
    if (targetImgIdx !== null) {
      _syncAnchorToCore();
    }
    _scheduleSettle();
  } finally {
    _viewportProgram--;
  }
  return true;
}

export function isListIndexMapped(listIndex) {
  return _listToImgIdx.has(listIndex);
}

export function getAnchorImgIdx() {
  return _anchorImgIdx;
}

export function getFirstImageIndex() {
  return _imageIndex[0]?.listIndex ?? -1;
}

export function getLastImageIndex() {
  return _imageIndex[_imageIndex.length - 1]?.listIndex ?? -1;
}

function _revealBeforeLeavingStrip(direction) {
  return direction < 0 && getFirstImageIndex() > 0 && !triggerRevealListTop();
}

export function jumpManhwa(direction) {
  if (!_active || _imageIndex.length === 0) return false;
  const state = Core.getState();
  const edgeIndex = direction < 0 ? getFirstImageIndex() : getLastImageIndex();
  if (direction < 0 && state.index === edgeIndex) {
    if (!isStripAtTop()) return alignListItemTop(edgeIndex);
    if (_revealBeforeLeavingStrip(direction)) return true;
  }
  const beyondEdge = state.index >= 0 && (direction < 0 ? state.index <= edgeIndex : state.index >= edgeIndex);
  let targetIndex = beyondEdge ? (direction < 0 ? 0 : state.list.length - 1) : edgeIndex;
  if (direction > 0 && state.index === edgeIndex && edgeIndex === state.list.length - 1 && !_listToImgIdx.has(0)) {
    targetIndex = 0;
  }
  const selection = Core.selectIndex(targetIndex);
  const handled = !_listToImgIdx.has(targetIndex) ||
    (direction < 0 ? alignListItemTop(targetIndex) : alignListItemBottom(targetIndex));
  if (targetIndex === 0) {
    triggerRevealListTop();
    selection.then(() => {
      if (Core.getState().index === targetIndex) triggerRevealListTop();
    });
  }
  return handled;
}

export function navigateManhwa(delta, { stayInStrip = false } = {}) {
  if (!_active || _imageIndex.length === 0) return false;
  const state = Core.getState();
  const targetIndex = state.index < 0
    ? (delta < 0 ? getLastImageIndex() : getFirstImageIndex())
    : (state.index + delta + state.list.length) % state.list.length;
  if (stayInStrip && _listToImgIdx.has(state.index) && !_listToImgIdx.has(targetIndex)) {
    return true;
  }
  if (state.index < 0) {
    Core.selectIndex(delta < 0 ? getLastImageIndex() : getFirstImageIndex());
  } else {
    Core.navigate(delta);
  }
  const mapped = _listToImgIdx.get(targetIndex);
  if (mapped !== undefined) {
    if (_isBottomItem(mapped) && _imageIndex.length > 1) {
      return alignListItemBottom(targetIndex);
    }
    return alignListItemTop(targetIndex);
  }
  // Landed on an entry with no strip mapping (folder edge):
  // highlight-only. The overlay shows, and the strip and its anchor stay
  // exactly where they are.
  return true;
}

export function pageStrip(direction, pageMultiplier = 1, { stayInStrip = false } = {}) {
  if (!_active || !_viewportState || !_layout.offsets.length || _imageIndex.length === 0) return false;
  // Outside the strip, keep walking the file list until media is selected.
  if (!_listToImgIdx.has(Core.getState().index)) {
    return stayInStrip ? true : navigateManhwa(direction);
  }
  const scale = _viewportState.getScale() || 1;
  const vpH = _viewport?.clientHeight || 800;
  const colVisualH = (_layout.totalHeight || 0) * scale;

  const ty = _viewportState.getTy() || 0;
  const maxTy = (colVisualH - vpH) / 2;
  const minTy = -(colVisualH - vpH) / 2;
  const atBoundary = direction < 0 ? ty >= maxTy - 0.5 : ty <= minTy + 0.5;
  const indexDirection = direction * _flipY();

  if (colVisualH <= vpH || atBoundary) {
    const targetIdx = indexDirection > 0 ? getLastImageIndex() : getFirstImageIndex();
    if (targetIdx !== -1) {
      if (Core.getState().index === targetIdx) {
        if (stayInStrip) return true;
        if (_revealBeforeLeavingStrip(indexDirection)) return true;
        return navigateManhwa(indexDirection);
      }
      Core.selectIndex(targetIdx);
      if (direction > 0) {
        alignListItemBottom(targetIdx);
      } else {
        if (!stayInStrip) triggerRevealListTop();
        alignListItemTop(targetIdx);
      }
    }
    return true;
  }

  const step = Math.max(1, pageMultiplier) * vpH;

  const targetTy = direction > 0 ? Math.max(minTy, ty - step) : Math.min(maxTy, ty + step);
  _anchorHoldover = null;
  _viewportState.panTo(_viewportState.getTx(), targetTy);
  _strip.style.transform = _viewportState.getTransform();
  _updateWindow();
  _syncAnchorToCore();
  _scheduleSettle();
  return true;
}

/**
 * Pan so column position colY (unzoomed) lands at the viewport top.
 * ty is screen px, clamped to column ends. Preserves horizontal pan.
 */
function _topAlignColumnY(colY, targetTx = null) {
  if (!_viewportState || !_layout.offsets.length) return;
  const scale = _viewportState.getScale() || 1;
  const vpH = _viewport?.clientHeight || 800;
  const colH = (_layout.totalHeight || 0) * scale;
  if (colH <= vpH + 0.5) {
    _centerColumnY((_layout.totalHeight || 0) / 2, targetTx);
    return;
  }
  const targetTy = computeTopAlignTy({
    slotTop: colY,
    totalHeight: _layout.totalHeight || 0,
    scale,
    viewportHeight: vpH,
    flipY: _flipY(),
  });
  const tx = targetTx !== null ? targetTx : _viewportState.getTx();
  _lastTy = targetTy;
  _lastAnchorTy = targetTy;
  _viewportState.panTo(tx, targetTy);
  _strip.style.transform = _viewportState.getTransform();
}

/**
 * Pan so column position colY (unzoomed) lands at the viewport bottom.
 * ty is screen px, clamped to column ends. Preserves horizontal pan.
 */
function _bottomAlignColumnY(colY, targetTx = null) {
  if (!_viewportState || !_layout.offsets.length) return;
  const scale = _viewportState.getScale() || 1;
  const vpH = _viewport?.clientHeight || 800;
  const colH = (_layout.totalHeight || 0) * scale;
  if (colH <= vpH + 0.5) {
    _centerColumnY((_layout.totalHeight || 0) / 2, targetTx);
    return;
  }
  const targetTy = computeBottomAlignTy({
    slotBottom: colY,
    totalHeight: _layout.totalHeight || 0,
    scale,
    viewportHeight: vpH,
    flipY: _flipY(),
  });
  const tx = targetTx !== null ? targetTx : _viewportState.getTx();
  _lastTy = targetTy;
  _lastAnchorTy = targetTy;
  _viewportState.panTo(tx, targetTy);
  _strip.style.transform = _viewportState.getTransform();
}

/**
 * Pan so column position colY (unzoomed) lands at the viewport center.
 * ty is screen px, so the offset scales with zoom. Preserves horizontal pan.
 */
function _centerColumnY(colY, targetTx = null) {
  if (!_viewportState || !_layout.offsets.length) return;
  const scale = _viewportState.getScale() || 1;
  const targetTy = columnCenterTy(colY, _layout.totalHeight, scale, _flipY());
  const tx = targetTx !== null ? targetTx : _viewportState.getTx();
  _lastTy = targetTy;
  _lastAnchorTy = targetTy;
  _viewportState.panTo(tx, targetTy);
  _strip.style.transform = _viewportState.getTransform();
}

function _activate(state) {
  if (_active) return;
  _active = true;
  _viewport.classList.add('manhwa-active');

  const isLocked = state.archiveEncryption === 'password_required' || state.archiveEncryption === 'password_incorrect';
  _imageIndex = isLocked ? [] : _buildImageIndex(state.list || []);
  _trackedMaxWidth = null;
  _scanContainerKey = null;
  _lastList = state.list;
  _lastMode = state.mode;
  _lastArchivePath = state.archivePath;
  _lastDirectory = state.directory;
  _lastArchiveEncryption = state.archiveEncryption;
  _lastMediaRevision = state.mediaRevision;
  _lastTy = null;
  _lastScale = null;
  _lastFlipY = null;
  _anchorHoldover = null;
  _anchorHoldoverAlignTop = true;
  _lastAnchorTy = null;
  _lastAnchorScale = null;
  _lastAnchorVph = null;
  _lastSyncedListIndex = null;
  _lastVisSig = null;
  _layoutScale = null;

  if (_strip) {
    _strip.dataset.scaling = state.scalingMode || 'bilinear';
    _updateGrillAngles();
  }

  _ensureStripSpacers();

  _anchorImgIdx = _resolveOpenAnchor(state);

  const knownW = state.naturalWidth || (_viewportState?.getNaturalW?.() || 0);
  const knownH = state.naturalHeight || (_viewportState?.getNaturalH?.() || 0);
  if (_anchorImgIdx >= 0 && _imageIndex[_anchorImgIdx] && knownW > 0 && knownH > 0) {
    const anchorItem = _imageIndex[_anchorImgIdx];
    anchorItem.naturalWidth = knownW;
    anchorItem.naturalHeight = knownH;
    anchorItem.decoded = true;
  }
  if (_anchorImgIdx >= 0 && _imageIndex[_anchorImgIdx] && Array.isArray(state.src) && state.src.length > 0) {
    const anchorEntry = _imageIndex[_anchorImgIdx].entry;
    const key = _getIcoKey(anchorEntry, state);
    _icoCache.set(key, state.src);
  }

  _lastFitMode = state.fitMode || state.config?.frontend_data?.fit_mode || 'none';
  _lastFitModeGen = state.fitModeGen !== undefined ? state.fitModeGen : -1;
  _fireScan();
  _openWidthGate(true);
}

function _clearCaches() {
  _resetMountQueue();
  for (const [, node] of _mounted) {
    _detachStripNode(node);
    _releaseStripNode(node);
  }
  _mounted.clear();
  _liveSlots.clear();
  _liveTypes.clear();

  for (const [, node] of _prefetchedImages) {
    _releaseStripNode(node);
  }
  _prefetchedImages.clear();

  for (const [, pre] of _prefetching) {
    pre.onload = null;
    pre.onerror = null;
    pre.removeAttribute('src');
  }
  _prefetching.clear();
  for (const [, slot] of _slots) {
    slot.remove();
    _releaseSlotNode(slot);
  }
  _slots.clear();
  _icoCache.clear();
  if (_strip) {
    _strip.querySelectorAll('.manhwa-slot').forEach((n) => n.remove());
    _strip.style.setProperty('--strip-spacer-top', '0px');
    _strip.style.setProperty('--strip-spacer-bottom', '0px');
    _strip.style.setProperty('--strip-width', '0px');
    _strip.style.setProperty('--slot-grill-top', '0px');
    _strip.style.setProperty('--slot-grill-height', '0px');
  }
}

function _deactivate() {
  if (!_active) return;
  _resetMountQueue();
  _active = false;

  const primaryImgIdx = _listToImgIdx.get(Core.getState()?.index);
  const anchorIdx = (_anchorImgIdx >= 0 ? _anchorImgIdx : (primaryImgIdx !== undefined ? primaryImgIdx : 0));
  let anchorNode = _mounted.get(anchorIdx);
  let anchorSource = '_mounted';

  // Fall back to prefetched or completed prefetching entries when no node
  // has finished the sequential queue yet (fast toggle-off). _probeDims
  // covers completed images and metadata-ready videos alike.
  if (!anchorNode) {
    anchorNode = _prefetchedImages.get(anchorIdx);
    if (anchorNode) {
      anchorSource = '_prefetchedImages';
    } else {
      const pre = _prefetching.get(anchorIdx);
      if (pre && _probeDims(pre)) {
        anchorNode = pre;
        anchorSource = '_prefetching';
      }
    }
  }

  const anchorItem = _imageIndex[anchorIdx];
  const nodeW = anchorNode?.naturalWidth || anchorNode?.videoWidth || 0;
  const nodeH = anchorNode?.naturalHeight || anchorNode?.videoHeight || 0;
  const natW = nodeW || anchorItem?.naturalWidth || Core.getState()?.naturalWidth || 0;
  const natH = nodeH || anchorItem?.naturalHeight || Core.getState()?.naturalHeight || 0;

  if (anchorNode && (anchorNode.src || anchorNode.classList?.contains('ico-container')) && natW > 0 && natH > 0) {
    const sourceMap = anchorSource === '_mounted'
      ? _mounted
      : (anchorSource === '_prefetchedImages' ? _prefetchedImages : _prefetching);
    for (const [idx, node] of sourceMap) {
      if (node === anchorNode) {
        sourceMap.delete(idx);
        break;
      }
    }
    anchorNode.onload = null;
    anchorNode.onerror = null;
    anchorNode.onloadedmetadata = null;
    anchorNode.dataset.borrowedBridge = 'true';
    const targetFit = Core.getState()?.fitMode || _lastFitMode || 'window';
    _onBridgeHandoff?.(anchorNode, natW, natH, targetFit);
  }

  _viewport.classList.remove('manhwa-active');

  _lastTy = null;
  _lastScale = null;
  _lastFlipY = null;
  _lastFitMode = null;
  _lastFitModeGen = -1;
  _fitRefreshPending = false;
  _disarmEntryRefresh();
  _clearWidthGate();
  _anchorHoldover = null;
  _anchorHoldoverAlignTop = true;
  _lastAnchorTy = null;
  _lastAnchorScale = null;
  _lastAnchorVph = null;
  _lastSyncedListIndex = null;
  _lastVisSig = null;
  _layoutScale = null;

  if (_settleTimer) {
    clearTimeout(_settleTimer);
    _settleTimer = null;
  }

  _clearCaches();
  document.getElementById('manhwa-audio-overlay')?.replaceChildren();

  _imageIndex = [];
  _listToImgIdx.clear();
  _layout = { widestWidth: 0, columnWidth: 0, totalHeight: 0, offsets: [] };
  _lastList = null;
  _lastArchiveEncryption = null;
  _trackedMaxWidth = null;
  _scanContainerKey = null;
  if (hostsWorkspaceSurface('viewport')) window.__TAURI__?.core?.invoke('cancel_width_scan').catch(() => {});
}

function _onStateChange(state) {
  const manhwaOn = !!(state.manhwaEnabled ?? state.config?.frontend_data?.manhwa_enabled);

  if (manhwaOn && !_active) {
    _activate(state);
    return;
  }

  if (!manhwaOn && _active) {
    _deactivate();
    return;
  }

  if (!_active) return;

  if (_strip && state.scalingMode) {
    _strip.dataset.scaling = state.scalingMode;
  }

  const isLocked = state.archiveEncryption === 'password_required' || state.archiveEncryption === 'password_incorrect';
  const encryptionChanged = state.archiveEncryption !== _lastArchiveEncryption;
  const listChanged = state.list !== _lastList;
  const mediaChanged = state.mediaRevision !== _lastMediaRevision;
  const containerChanged = state.mode !== _lastMode ||
    state.archivePath !== _lastArchivePath ||
    state.directory !== _lastDirectory ||
    encryptionChanged;

  if (listChanged || containerChanged || mediaChanged) {
    // Refreshes keep the reading position; opening another entry must
    // replace the old anchor before the next selection sync.
    const anchorPath = _imageIndex[_anchorImgIdx]?.entry.path;
    const hasNewTarget = state.hasTargetEntry && state.list?.[state.index]?.path !== anchorPath;
    const preserveView = !containerChanged && _anchorImgIdx >= 0 && !hasNewTarget;
    const holdTop = preserveView && _layout.offsets[_anchorImgIdx] ? _slotTopY(_anchorImgIdx) : 0;
    const holdTrackedMaxW = _trackedMaxWidth;
    // Same-container reload: carried dims keep slots exact so the refresh
    // remounts without replaying the estimate staircase.
    const carryDims = !containerChanged
      ? new Map(_imageIndex.map((it) => [it.entry.path, it]))
      : null;

    _clearCaches();

    _imageIndex = isLocked ? [] : _buildImageIndex(state.list || []);
    if (carryDims) {
      for (const it of _imageIndex) {
        const old = carryDims.get(it.entry.path);
        if (old && old.decoded) {
          it.naturalWidth = old.naturalWidth;
          it.naturalHeight = old.naturalHeight;
          it.decoded = !mediaChanged;
        }
      }
    }
    _trackedMaxWidth = preserveView && !mediaChanged ? holdTrackedMaxW : null;
    _lastList = state.list;
    _lastMode = state.mode;
    _lastArchivePath = state.archivePath;
    _lastDirectory = state.directory;
    _lastArchiveEncryption = state.archiveEncryption;
    _lastMediaRevision = state.mediaRevision;
    _lastTy = null;
    _lastScale = null;
    _lastFlipY = null;
    _anchorHoldover = null;
    _anchorHoldoverAlignTop = true;
    _lastAnchorTy = null;
    _lastAnchorScale = null;
    _lastAnchorVph = null;
    if (!preserveView) {
      _lastSyncedListIndex = null;
      _lastVisSig = null;
    }
    _disarmEntryRefresh();
    _layoutScale = null;

    _ensureStripSpacers();
    _initEstimatedDimensions();
    for (const [, slot] of _slots) {
      slot.remove();
      _releaseSlotNode(slot);
    }
    _slots.clear();

    if (preserveView) {
      const remapped = _imageIndex.findIndex((it) => it.entry.path === anchorPath);
      if (remapped >= 0) {
        _anchorImgIdx = remapped;
        _updateLayout(remapped, holdTop);
        _lastFitMode = state.fitMode || state.config?.frontend_data?.fit_mode || 'none';
        _lastFitModeGen = state.fitModeGen !== undefined ? state.fitModeGen : -1;
        _updateWindow();
        if (mediaChanged) _fireScan();
        _scheduleSettle();
        return;
      }
      // Anchor file is gone: reopen from the surviving selection below.
    }

    _anchorImgIdx = _resolveOpenAnchor(state);

    _lastFitMode = state.fitMode || state.config?.frontend_data?.fit_mode || 'none';
    _lastFitModeGen = state.fitModeGen !== undefined ? state.fitModeGen : -1;
    _fireScan();
    _openWidthGate();
    return;
  }

  const fitModeChanged = (state.fitMode && state.fitMode !== _lastFitMode) || (state.fitModeGen !== undefined && state.fitModeGen !== _lastFitModeGen);
  if (fitModeChanged) {
    _disarmEntryRefresh();
    _lastFitMode = state.fitMode;
    _lastFitModeGen = state.fitModeGen !== undefined ? state.fitModeGen : _lastFitModeGen;
    _applyFitMode(state.fitMode);
    if (_imageIndex.some((it) => !it.decoded)) {
      _armEntryRefresh(false);
    }
    return;
  }

  // External index change (panel click/keyboard). Top align it. Ignored
  // while a pan is in flight: async Core notifies from heartbeat selects
  // land stale mid-hold and must not yank the strip back.
  if (!_anchorUpdateInProgress && state.index >= 0 && performance.now() - _lastPanAt > 150) {
    const mapped = _listToImgIdx.get(state.index);
    if (mapped !== undefined && mapped !== _anchorImgIdx) {
      const scale = _viewportState?.getScale() || 1;
      const vh = _viewport?.clientHeight || 800;
      const colH = (_layout.totalHeight || 0) * scale;
      if (colH > vh + 0.5) {
        if (_isBottomItem(mapped) && _imageIndex.length > 1) {
          alignListItemBottom(state.index);
        } else {
          alignListItemTop(state.index);
        }
      } else {
        _selectShortColumnAnchor(mapped);
      }
      _resumeMountedVideos();
    } else if (mapped === undefined) {
      // Unmapped pick puts the overlay up. Mounted videos keep decoding
      // behind it, so pause them the way legacy clears on a non video pick.
      _pauseMountedVideos();
    }
  }
}

export function setViewportState(vpState) {
  if (!vpState || _viewportState === vpState) return;
  _viewportState = vpState;
  _viewportState.subscribe(() => {
    if (!_active || !_strip) return;
    const scale = _viewportState.getScale() || 1;
    if (_layoutScale === null || seamOverlapForScale(_layoutScale) !== seamOverlapForScale(scale)) {
      // Seam overlap depends on zoom: rebuild offsets before positioning.
      // Offsets are built unzoomed, so only a seam change needs a rebuild.
      // Ordinary pan and zoom ticks at or above 100% keep seam at 1px and
      // stay on the indexed lookup path in _updateWindow.
      _updateLayout(_anchorImgIdx, _layout.offsets[_anchorImgIdx] ? _slotTopY(_anchorImgIdx) : 0);
    }
    _strip.style.transform = _viewportState.getTransform();
    _strip.style.setProperty('--zoom-scale', scale);
    _updateGrillAngles();
    ManhwaAudio.syncPills();
    // Programmatic viewport changes (fit, reset, layout) call _updateWindow
    // explicitly after the final ty is set. Intermediate zoomTo/panTo ticks
    // inside _viewportProgram would start mount flights at a transient ty,
    // whose slots get evicted when the next tick shifts the visible range.
    if (_viewportProgram === 0) {
      // During a manhwa-off toggle, the single-image viewer rewrites the
      // shared viewport state before _deactivate runs. The massive ty delta
      // from single-image geometry would clear the holdover and re-derive
      // the anchor to center. Gate on Core state to avoid clobbering the
      // index while deactivation is pending.
      const s = Core.getState();
      const stillManhwa = !!(s.manhwaEnabled ?? s.config?.frontend_data?.manhwa_enabled);
      if (!stillManhwa) return;
      _updateWindow();
      _scheduleSettle();
    }
  });
}

/** Admit a finished download into the index without tearing down mounted
 * nodes. Decoded dims ride over by stable listIndex, kept nodes reattach
 * to rebuilt slots, and only the new image decodes fresh. */
function _admitCompleted(destPath) {
  if (!_active || !destPath || _lastMode === 'archive' || !_lastDirectory) return;
  const norm = (p) => String(p || '').replace(/\//g, '\\').toLowerCase();
  if (!norm(destPath).startsWith(norm(_lastDirectory) + '\\')) return;
  const list = _lastList || [];
  const listIndex = list.findIndex((e) => norm(e.path) === norm(destPath));
  if (listIndex === -1) return;
  if (_listToImgIdx.has(listIndex)) return;
  const entry = list[listIndex];
  if (!entry || !FsUtils.isImageEntry(entry) || _isPendingEntry(entry)) return;

  const oldByList = new Map();
  for (const it of _imageIndex) oldByList.set(it.listIndex, it);
  const anchorListIndex = _anchorImgIdx >= 0 ? _imageIndex[_anchorImgIdx]?.listIndex : undefined;
  // Pre-growth anchor top: the column center moves as the admitted slot
  // lands, so the rebuild must hold the anchor like a decode correction.
  const holdTop = _layout.offsets[_anchorImgIdx] ? _slotTopY(_anchorImgIdx) : 0;

  _imageIndex = _buildImageIndex(list);
  const admitted = _listToImgIdx.get(listIndex);
  if (admitted === undefined) return;

  _initEstimatedDimensions();

  for (const it of _imageIndex) {
    const old = oldByList.get(it.listIndex);
    if (old && old.decoded) {
      it.naturalWidth = old.naturalWidth;
      it.naturalHeight = old.naturalHeight;
      it.decoded = true;
    }
  }

  // Remap mounted slots to new imgIdx without replacing DOM elements
  const newSlots = new Map();
  for (const [, slot] of _slots) {
    const li = Number(slot.dataset.listIndex);
    const ni = Number.isFinite(li) ? _listToImgIdx.get(li) : undefined;
    if (ni !== undefined) {
      slot.dataset.imgIdx = String(ni);
      slot.dataset.kind = _imageIndex[ni]?.kind || 'image';
      if (_imageIndex.length > 1) {
        slot.style.setProperty('--slot-backdrop-bg', computeSlotHue(ni, _imageIndex.length));
      }
      newSlots.set(ni, slot);
    } else {
      slot.remove();
      _releaseSlotNode(slot);
    }
  }
  _slots.clear();
  for (const [k, v] of newSlots) _slots.set(k, v);

  // Remap mounted images to new imgIdx without replacing DOM elements
  const newMounted = new Map();
  for (const [, img] of _mounted) {
    const li = Number(img.dataset.listIndex);
    const ni = Number.isFinite(li) ? _listToImgIdx.get(li) : undefined;
    if (ni !== undefined) {
      img.dataset.imgIdx = String(ni);
      newMounted.set(ni, img);
    } else {
      img.remove();
      _releaseStripNode(img);
    }
  }
  // Remap live slots to match new imgIdx
  const newLiveSlots = new Set();
  for (const oldIdx of _liveSlots) {
    const img = _mounted.get(oldIdx);
    if (!img) continue;
    const li = Number(img.dataset.listIndex);
    const ni = Number.isFinite(li) ? _listToImgIdx.get(li) : undefined;
    if (ni !== undefined) newLiveSlots.add(ni);
  }
  _liveSlots.clear();
  for (const ni of newLiveSlots) _liveSlots.add(ni);
  const newLiveTypes = new Map();
  for (const [oldIdx, type] of _liveTypes) {
    const img = _mounted.get(oldIdx);
    if (!img) continue;
    const li = Number(img.dataset.listIndex);
    const ni = Number.isFinite(li) ? _listToImgIdx.get(li) : undefined;
    if (ni !== undefined) newLiveTypes.set(ni, type);
  }
  _liveTypes.clear();
  for (const [k, v] of newLiveTypes) _liveTypes.set(k, v);

  _mounted.clear();
  for (const [k, v] of newMounted) _mounted.set(k, v);

  // Remap prefetched images
  const newPrefetched = new Map();
  for (const [, img] of _prefetchedImages) {
    const li = Number(img.dataset?.listIndex);
    const ni = Number.isFinite(li) ? _listToImgIdx.get(li) : undefined;
    if (ni !== undefined) {
      newPrefetched.set(ni, img);
    } else {
      _releaseNode(img);
    }
  }
  _prefetchedImages.clear();
  for (const [k, v] of newPrefetched) _prefetchedImages.set(k, v);

  // Remap mount queue entries
  _mountQueue = _mountQueue.map((e) => {
    const ni = _listToImgIdx.get(e.item.listIndex);
    return ni !== undefined ? { ...e, imgIdx: ni, item: _imageIndex[ni] } : null;
  }).filter(Boolean);

  if (_mountInFlight !== -1) {
    const inFlightItem = _imageIndex[_mountInFlight];
    if (inFlightItem) {
      const ni = _listToImgIdx.get(inFlightItem.listIndex);
      _mountInFlight = ni !== undefined ? ni : -1;
    }
  }

  if (anchorListIndex !== undefined) {
    const remapped = _imageIndex.findIndex((it) => it.listIndex === anchorListIndex);
    _anchorImgIdx = remapped;
  }

  // Preserve the user's zoom and position exactly: no re-fit on admit, and
  // the rebuild holds the anchor against the column growth the same way a
  // decode correction does. Without the hold, admitted pages above shove
  // everything below, which reads as a position reset mid-chapter.
  _updateLayout(_anchorImgIdx >= 0 ? _anchorImgIdx : null, holdTop);
  _updateWindow();
  _scheduleSettle();

  // The completed row itself was selected while pending: jump to it now.
  // The overlay clears here too, so resume like the mapped pick path does.
  if (Core.getState().index === listIndex) {
    alignListItemTop(listIndex);
    _resumeMountedVideos();
  }
}

export function initManhwaStrip(viewportState) {
  if (viewportState) setViewportState(viewportState);
  _viewport = document.getElementById('viewport');
  _strip = document.getElementById('manhwa-strip');
  if (!_viewport || !_strip) return;
  _ensureStripSpacers();

  if (_initialized) return;
  _initialized = true;

  initManhwaAudio({
    Core,
    FsUtils,
    getScale: () => _viewportState?.getScale() || 1,
  });

  Core.onStateChange(_onStateChange);

  if (window.__TAURI__?.event?.listen) {
    window.__TAURI__.event.listen('manhwa-max-width', (event) => {
      const { container, max_width, done } = event.payload || {};
      _onMaxWidthReport(container, max_width, done === true);
    });
  }

  window.addEventListener('quivit-download-complete', (e) => {
    _admitCompleted(e.detail?.destPath);
  });

  const ro = new ResizeObserver(() => {
    if (!_active || !_viewportState) return;
    const scale = _viewportState.getScale() || 1;
    if (_layoutScale === null || seamOverlapForScale(_layoutScale) !== seamOverlapForScale(scale)) {
      _updateLayout(_anchorImgIdx, _layout.offsets[_anchorImgIdx] ? _slotTopY(_anchorImgIdx) : 0);
    }
    _applyFitMode(Core.getState()?.fitMode || _lastFitMode, _anchorImgIdx, _anchorHoldoverAlignTop);
  });
  ro.observe(_viewport);
}

export function isManhwaStripActive() {
  return _active;
}

/** Read only snapshot for the column filter pipeline. The pipeline draws
 * mounted nodes into its own staging canvas and must not mutate this. */
export function getManhwaColumnSnapshot() {
  if (!_active) return null;
  let ico = null;
  if (_mounted.size > 0) {
    const state = { mode: _lastMode, archivePath: _lastArchivePath, mediaRevision: _lastMediaRevision };
    for (const [imgIdx, node] of _mounted) {
      if (!node) continue;
      const item = _imageIndex[imgIdx];
      if (!item?.entry) continue;
      const name = item.entry.name || item.entry.path || '';
      if (!name || !FsUtils.isIco(name)) continue;
      const key = _getIcoKey(item.entry, state);
      if (!key) continue;
      const sizes = _icoCache.get(key);
      if (!sizes || sizes.length === 0) continue;
      if (!ico) ico = new Map();
      ico.set(imgIdx, { key, sizes });
    }
  }
  return {
    offsets: _layout.offsets,
    totalHeight: _layout.totalHeight,
    columnWidth: _layout.columnWidth || _layout.widestWidth || 0,
    items: _imageIndex,
    nodes: _mounted,
    liveSlots: _liveSlots,
    liveTypes: _liveTypes,
    ico,
  };
}

let _onRevealListTop = null;
export function setRevealListTop(fn) {
  _onRevealListTop = fn;
}


export function triggerRevealListTop() {
  return _onRevealListTop?.() ?? true;
}

let _onSlotMounted = null;
export function setOnSlotMounted(fn) {
  _onSlotMounted = fn;
}

let _onBridgeHandoff = null;
export function setOnBridgeHandoff(fn) {
  _onBridgeHandoff = fn;
}
