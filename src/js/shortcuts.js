/**
 * shortcuts.js - keyboard shortcut matching and command dispatch.
 */

import { formatKeysCombo, findAction, rebuildBindMap, normalizeCombo, formatKeyName, normalizeList, isModifierKey, DOUBLE_CLICK_COMBOS, DOUBLE_CLICK_MS } from './services/keyCombo.js';
import { resolveViewportHalf } from './services/viewerMath.js';
import { Statusbar } from './menubar/statusbar.js';
import { closeMenus, syncViewMenu } from './menubar.js';
export const activeKeys = new Set();
export const activeButtons = new Set();

const VIEWPORT_UI_SELECTOR = '#file-panel, #menubar, .menu-dropdown, #statusbar, #quivit-recorder-badge, #drop-overlay, #password-overlay, #url-overlay, #fullscreen-exit-region, .audio-control-container, .manhwa-volume, [data-ui]';
const INTERACTIVE_VIEWPORT_SELECTOR = 'button, input, textarea, select, a';

export function isViewportUiTarget(target) {
  return !!(target && typeof target.closest === 'function' && target.closest(VIEWPORT_UI_SELECTOR));
}

function isEligibleViewportTarget(target, state) {
  if (document.body?.classList?.contains('is-importing-url')) return false;
  if (document.querySelector('#menubar .menu-item.open')) return false;
  if (!state?.src || state.mode === 'empty') return false;
  const vp = document.getElementById('viewport');
  if (!vp || vp.classList.contains('empty')) return false;
  if (!target || !vp.contains(target)) return false;
  if (isViewportUiTarget(target) || target.closest?.(INTERACTIVE_VIEWPORT_SELECTOR)) return false;
  return true;
}

export function updateMenuShortcuts(config) {
  const binds = config?.frontend_data?.keybinds || {};
  for (const [id, combo] of Object.entries(binds)) {
    const shortcut = document.querySelector(`#${id} .shortcut`);
    if (shortcut) shortcut.textContent = normalizeList(combo)[0] || combo;
  }
}

// Scroll-wheel modifier latch (Options > Keys > Scroll Wheel > Toggle).
// In 'toggle' mode, pressing the zoom modifier once enters a sticky "zoom
// mode" so the wheel keeps zooming without holding the key; pressing it again
// exits. The toggle key is derived from the zoom scroll bindings so rebinding
// zoom to e.g. Alt+ScrollUp makes Alt the toggle key.
// The backend stores the current latch with other runtime state in
// quivit_state.json. See the persistence policy in core.js.
let _toggleLatched = false;
let _toggleKeyDown = false;
let _toggleChordBroken = false;
let _cachedToggleKeys = ['Control'];
let _cachedToggleKeysLower = ['control'];

export function resetScrollLatch() {
  _toggleLatched = false;
  _toggleKeyDown = false;
  _toggleChordBroken = false;
  // Core.loadConfig() follows this call. syncScrollLatch() then updates the
  // indicator once through quivit-config-loaded.
}

// Re-read the persisted latch after config loads (startup or Options Apply &
// Close). Only meaningful in 'toggle' modifier mode; in 'hold' mode a stale
// latch must not show the badge or latch zoom.
export function syncScrollLatch(config) {
  _toggleLatched = isToggleModifier(config) && config?.frontend_data?.scroll_zoom_latched === true;
  _cachedToggleKeys = _getToggleEventKeys(config);
  _cachedToggleKeysLower = _cachedToggleKeys.map(k => k.toLowerCase());
  _updateScrollIndicator(config);
}

function isToggleModifier(config) {
  return config?.frontend_data?.scroll_zoom_modifier === 'toggle';
}

// Derive scroll-wheel modifiers from config so rebinding zoom or pan also
// updates the indicator. The result is deduplicated and unordered. `ids`
// limits the lookup to zoom or pan bindings.
const _SCROLL_ZOOM_IDS = ['cmd-zoom-in', 'cmd-zoom-out'];
const _SCROLL_PAN_IDS = ['cmd-pan-up', 'cmd-pan-down', 'cmd-pan-left', 'cmd-pan-right'];
const _SCROLL_ALL_IDS = [..._SCROLL_ZOOM_IDS, ..._SCROLL_PAN_IDS];
const _MODIFIER_LOWER = { Ctrl: 'control', Alt: 'alt', Shift: 'shift', Meta: 'meta' };
const _MODIFIER_KEYS = new Set(['control', 'alt', 'shift', 'meta']);
function getScrollModifierKeys(config, ids = _SCROLL_ALL_IDS) {
  const binds = config?.frontend_data?.keybinds || {};
  const found = new Set();
  for (const id of ids) {
    const combo = binds[id];
    const list = normalizeList(combo);
    for (const c of list) {
      if (typeof c === 'string' && /Scroll(Up|Down)$/.test(c)) {
        const token = c.split('+').find(t => _MODIFIER_LOWER[t] !== undefined);
        if (token) found.add(token);
      }
    }
  }
  return Array.from(found);
}

// The e.key names for modifiers that act as the zoom toggle, derived from
// the zoom scroll bindings. Falls back to ['Control'] if no modifier is bound.
const _TOKEN_TO_EVENT_KEY = { Ctrl: 'Control', Alt: 'Alt', Shift: 'Shift', Meta: 'Meta' };
function _getToggleEventKeys(config) {
  const zoomMods = getScrollModifierKeys(config, _SCROLL_ZOOM_IDS);
  if (zoomMods.length === 0) return ['Control'];
  return zoomMods.map(m => _TOKEN_TO_EVENT_KEY[m]).filter(Boolean);
}

function syncModifierKeys(e) {
  if (e.ctrlKey) activeKeys.add('control'); else if (e.key !== 'Control') activeKeys.delete('control');
  if (e.altKey) activeKeys.add('alt'); else if (e.key !== 'Alt') activeKeys.delete('alt');
  if (e.shiftKey) activeKeys.add('shift'); else if (e.key !== 'Shift') activeKeys.delete('shift');
  if (e.metaKey) activeKeys.add('meta'); else if (e.key !== 'Meta') activeKeys.delete('meta');
}

// The status bar reports the active scroll-wheel modifier. Hold mode shows a
// held bound modifier. Toggle mode shows the zoom latch or a held pan modifier.
// The modes are mutually exclusive. Skip DOM work when the output is unchanged.
function _updateScrollIndicator(config) {

  let text = '';
  let held = false;
  let latched = false;

  if (isToggleModifier(config)) {
    if (_toggleLatched) {
      text = 'Scroll Zoom: Toggled';
      latched = true;
    } else {
      // Without the latch, held pan modifiers and modifier keys affect the indicator.
      const toggleTokens = getScrollModifierKeys(config, _SCROLL_ZOOM_IDS);
      const effectiveToggle = toggleTokens.length > 0 ? toggleTokens : ['Ctrl'];
      const mods = ['Ctrl', 'Alt', 'Shift']
        .filter(m => !effectiveToggle.includes(m))
        .filter(m => activeKeys.has(_MODIFIER_LOWER[m]));
      held = mods.length > 0;
      if (held) text = `${mods.join('+')}: Held`;
    }
  } else {
    const mods = ['Ctrl', 'Alt', 'Shift']
      .filter(m => activeKeys.has(_MODIFIER_LOWER[m]));
    held = mods.length > 0;
    if (held) text = `${mods.join('+')}: Held`;
  }

  Statusbar.setScrollIndicatorState(text, held, latched);
}

// Only the main file list accepts wheel navigation over UI chrome.
function isWheelOverUI(e) {
  if (document.getElementById('url-overlay')?.classList.contains('active')) return true;
  if (document.getElementById('password-overlay')?.classList.contains('active')) return true;
  const el = e.target;
  if (el.closest?.('#file-list')) return false;
  return !!(el.closest?.('#file-panel, #menubar, .menu-dropdown, #statusbar, #quivit-recorder-badge, #url-overlay, #password-overlay, [data-ui]'));
}

const KEYBOARD_PAN_VECTORS = {
  'cmd-pan-up': { x: 0, y: 1 },
  'cmd-pan-left': { x: 1, y: 0 },
  'cmd-pan-down': { x: 0, y: -1 },
  'cmd-pan-right': { x: -1, y: 0 },
};

let keyboardPanBindings = [];

function keybindTokenToActiveKey(token) {
  const lower = token.toLowerCase();
  if (lower === 'ctrl') return 'control';
  if (lower === 'space') return ' ';
  if (lower.startsWith('scroll') || lower.startsWith('mouse') || lower.startsWith('double')) return null;
  return lower;
}

function updateKeyboardPanBindings(config) {
  const binds = config?.frontend_data?.keybinds || {};
  keyboardPanBindings = [];

  for (const [actionId, vector] of Object.entries(KEYBOARD_PAN_VECTORS)) {
    const raw = binds[actionId];
    const list = normalizeList(raw);
    for (const combo of list) {
      if (typeof combo !== 'string') continue;
      const tokens = normalizeCombo(combo).split('+').map(keybindTokenToActiveKey);
      if (tokens.length > 0 && tokens.every(Boolean)) {
        keyboardPanBindings.push({ actionId, tokens, vector });
      }
    }
  }
}

function keyboardPanBindingHeld(binding) {
  for (const token of binding.tokens) {
    if (!activeKeys.has(token)) return false;
  }
  for (const modifier of _MODIFIER_KEYS) {
    if (activeKeys.has(modifier) && !binding.tokens.includes(modifier)) return false;
  }
  return true;
}

function readKeyboardPanVector() {
  let x = 0;
  let y = 0;
  const activeActions = new Set();

  for (const binding of keyboardPanBindings) {
    if (activeActions.has(binding.actionId) || !keyboardPanBindingHeld(binding)) continue;
    activeActions.add(binding.actionId);
    x += binding.vector.x;
    y += binding.vector.y;
  }

  return { x, y };
}

function isInteractiveKeyTarget(e) {
  const target = e.target;
  if (!target) return false;
  // Menubar triggers and dropdown items must not block global shortcuts.
  if (target.closest?.('#menubar, .menu-dropdown')) return false;

  const tag = target.tagName;
  if (tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT') return true;
  if (target.isContentEditable) return true;
  if (tag === 'BUTTON' || target.closest?.('button')) {
    return !e.altKey && !e.ctrlKey && !e.metaKey && (e.key === ' ' || e.key === 'Enter');
  }
  return false;
}

export function bindKeyboardShortcuts({ Core, dispatchAction, dispatchKeyboardPan }) {
  let pendingContextMenuDelayMs = 0;
  let maybeDeferredContextMenu = false;
  let suppressRightContextMenu = false;
  let lastRightDown = null;

  function cancelDeferredContextMenu() {
    const hadUnconsumedDelay = pendingContextMenuDelayMs > 0;
    if (hadUnconsumedDelay) pendingContextMenuDelayMs = -1;
    if (!maybeDeferredContextMenu && !hadUnconsumedDelay) return;
    maybeDeferredContextMenu = false;
    window.__TAURI__?.core?.invoke?.('cancel_deferred_context_menu').catch(() => {});
  }

  function suppressDoubleRightContextMenu() {
    lastRightDown = null;
    suppressRightContextMenu = true;
    maybeDeferredContextMenu = true;
    cancelDeferredContextMenu();
  }

  window.__quivitTakeContextMenuDelay = () => {
    const delay = pendingContextMenuDelayMs;
    pendingContextMenuDelayMs = 0;
    if (delay > 0) maybeDeferredContextMenu = true;
    return delay;
  };
  updateKeyboardPanBindings(Core.getState().config);
  rebuildBindMap(Core.getState().config);
  window.addEventListener('quivit-config-loaded', () => {
    const config = Core.getState().config;
    updateKeyboardPanBindings(config);
    rebuildBindMap(config);
  });

  function dispatchMouseButton(button, e) {
    if (document.body?.classList?.contains('is-importing-url')) return false;
    const combo = formatKeysCombo(activeKeys, new Set([button]));
    const actionId = findAction(Core.getState().config, combo);
    if (!actionId) return false;

    e.preventDefault();
    e.stopPropagation();
    closeMenus();
    if (document.activeElement?.closest?.('#menubar, .menu-dropdown')) {
      document.activeElement.blur();
    }
    dispatchAction(actionId);
    return true;
  }

  function handleSideButtonPress(e) {
    if (e.button !== 3 && e.button !== 4) return false;

    e.preventDefault();
    e.stopPropagation();
    return dispatchMouseButton(e.button, e);
  }

  function suppressSideButtonRelease(e) {
    if (e.button !== 3 && e.button !== 4) return false;

    e.preventDefault();
    e.stopPropagation();
    return true;
  }

  let _holdToggleAction = null;
  let _holdPendingState = null;

  function _commitHoldToggle() {
    if (_holdToggleAction === 'cmd-toggle-manhwa') {
      const targetState = _holdPendingState;
      _holdToggleAction = null;
      _holdPendingState = null;
      const currentReal = !!(Core.getState().manhwaEnabled ?? Core.getState().config?.frontend_data?.manhwa_enabled);
      if (targetState !== null && targetState !== currentReal) {
        Core.setManhwaMode(targetState, { persist: true });
      } else {
        Statusbar.syncManhwaIndicator(Core.getState());
        syncViewMenu(Core.getState());
      }
    }
  }

  const handleShortcut = (e) => {
    // Ignore bare modifiers for dispatch
    if (e.type === 'keydown' && isModifierKey(e.key)) return;

    if (e.type === 'mousedown') {
      const isUI = e.target.closest('.menu-item, #statusbar, .file-panel-header');
      if (isUI) return;
    }

    const actionId = findAction(Core.getState().config, formatKeysCombo(activeKeys, activeButtons));
    if (!actionId) return;

    if (actionId === 'cmd-toggle-manhwa') {
      if (e.repeat) {
        e.preventDefault();
        _holdPendingState = !_holdPendingState;
        const mockState = { ...Core.getState(), manhwaEnabled: _holdPendingState };
        Statusbar.syncManhwaIndicator(mockState, { preserveSpace: true });
        syncViewMenu(mockState);
        return;
      }
      _holdToggleAction = actionId;
      _holdPendingState = !(Core.getState().manhwaEnabled ?? Core.getState().config?.frontend_data?.manhwa_enabled);
    } else if (e.repeat && (actionId.startsWith('cmd-toggle-') || actionId.startsWith('cmd-spread-direction-'))) {
      // Other mode toggles must not auto-repeat on key-hold, keeping the initial mode
      // static without thrashing layout or re-anchoring.
      e.preventDefault();
      return;
    }

    e.preventDefault();
    closeMenus();
    if (document.activeElement?.closest?.('#menubar, .menu-dropdown')) {
      document.activeElement.blur();
    }
    dispatchAction(actionId);
  };

  window.addEventListener('keydown', (e) => {
    lastRightDown = null;
    cancelDeferredContextMenu();
    if (document.body?.classList?.contains('is-importing-url')) {
      return;
    }
    syncModifierKeys(e);

    const config = Core.getState().config;
    const isCtrlF = ((e.ctrlKey && !e.metaKey) || (e.metaKey && !e.ctrlKey)) && !e.altKey && !e.shiftKey && (e.key === 'f' || e.key === 'F');
    const ctrlFAction = isCtrlF ? (findAction(config, 'Ctrl+f') || findAction(config, 'Meta+f')) : null;
    if (ctrlFAction) {
      e.preventDefault();
    }

    if (isInteractiveKeyTarget(e)) {
      if (e.target?.id === 'file-panel-search') {
        activeKeys.add(e.key.toLowerCase());
        const actionId = findAction(config, formatKeysCombo(activeKeys, activeButtons));
        if (actionId === 'cmd-focus-file-search') {
          e.preventDefault();
          dispatchAction(actionId);
        }
      }
      return;
    }

    if (e.key === 'Enter' && !e.altKey && !e.ctrlKey && !e.shiftKey && !e.metaKey && (!document.activeElement || document.activeElement === document.body)) {
      const state = Core.getState();
      if (state.fileListVisible) {
        const fileListUl = document.getElementById('file-list');
        if (fileListUl) {
          fileListUl.focus({ preventScroll: true });
          fileListUl.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
          e.preventDefault();
          return;
        }
      }
    }

    if (['ArrowUp', 'ArrowDown', 'ArrowLeft', 'ArrowRight', ' ', 'Alt'].includes(e.key)) {
      e.preventDefault();
    }

    // Track a clean toggle-key tap so 'toggle' mode can latch zoom without
    // being triggered by ordinary shortcuts like Ctrl+X.
    if (_cachedToggleKeys.includes(e.key)) {
      if (!e.repeat) {
        _toggleKeyDown = true;
        _toggleChordBroken = false;
      }
    } else {
      if (_toggleKeyDown) _toggleChordBroken = true;
    }

    activeKeys.add(e.key.toLowerCase());
    const actionId = findAction(config, formatKeysCombo(activeKeys, activeButtons));
    if (actionId && !KEYBOARD_PAN_VECTORS[actionId]) {
      handleShortcut(e);
      if (isModifierKey(e.key)) _updateScrollIndicator(config);
      return;
    }

    const keyboardPanVector = readKeyboardPanVector();
    if (keyboardPanVector.x !== 0 || keyboardPanVector.y !== 0) {
      e.preventDefault();
      closeMenus();
      if (document.activeElement?.closest?.('#menubar, .menu-dropdown')) {
        document.activeElement.blur();
      }
      dispatchKeyboardPan?.(keyboardPanVector.x, keyboardPanVector.y);
      if (isModifierKey(e.key)) _updateScrollIndicator(config);
      return;
    }

    handleShortcut(e);
    if (isModifierKey(e.key)) _updateScrollIndicator(Core.getState().config);
  });

  function clearHeldKeys() {
    _commitHoldToggle();
    activeKeys.clear();
    activeButtons.clear();
    _updateScrollIndicator(Core.getState().config);
  }

  window.addEventListener('keyup', (e) => {
    activeKeys.delete(e.key.toLowerCase());
    syncModifierKeys(e);
    if (isInteractiveKeyTarget(e)) {
      clearHeldKeys();
      return;
    }
    if (_holdToggleAction) {
      _commitHoldToggle();
    }
    const config = Core.getState().config;
    if (_cachedToggleKeys.includes(e.key)) {
      // A standalone toggle-key press/release (no other key in between)
      // toggles the sticky zoom latch in 'toggle' mode.
      if (_toggleKeyDown && !_toggleChordBroken && isToggleModifier(config)) {
        _toggleLatched = !_toggleLatched;
        _updateScrollIndicator(config);
        config.frontend_data.scroll_zoom_latched = _toggleLatched;
        Core.persistConfig({ debounceMs: 1500 });
      }
      _toggleKeyDown = false;
      _toggleChordBroken = false;
    }
    if (isModifierKey(e.key)) _updateScrollIndicator(config);
  });

  window.addEventListener('focusin', (e) => {
    if (isInteractiveKeyTarget(e)) {
      clearHeldKeys();
    }
  });

  window.addEventListener('paste', () => {
    clearHeldKeys();
  });

  window.addEventListener('quivit-reset-held-keys', () => {
    clearHeldKeys();
  });

  window.addEventListener('blur', () => {
    suppressRightContextMenu = false;
    cancelDeferredContextMenu();
    lastRightDown = null;
    clearHeldKeys();
  });

  window.addEventListener('contextmenu', (e) => {
    if (suppressRightContextMenu) {
      suppressRightContextMenu = false;
      // Preserve -1 if Click 1's ExecuteScript has not yet consumed it; Click 2's
      // own ContextMenuRequested will not fire because preventDefault() cancels it.
      if (pendingContextMenuDelayMs > 0) pendingContextMenuDelayMs = 0;
      lastRightDown = null;
      e.preventDefault();
      return;
    }

    const state = Core.getState();
    const hasDoubleRightBind = !!findAction(state.config, DOUBLE_CLICK_COMBOS[2]);
    const now = Date.now();
    const freshRightPress = lastRightDown
      && lastRightDown.eligible
      && (now - lastRightDown.time) < 2000;

    if (hasDoubleRightBind && freshRightPress && isEligibleViewportTarget(e.target, state)) {
      pendingContextMenuDelayMs = Math.max(0, DOUBLE_CLICK_MS - (now - lastRightDown.time));
    } else {
      pendingContextMenuDelayMs = 0;
    }
    lastRightDown = null;
  }, { capture: true });

  window.addEventListener('mousedown', (e) => {
    suppressRightContextMenu = false;
    if (e.button !== 2) {
      lastRightDown = null;
      cancelDeferredContextMenu();
    } else {
      lastRightDown = {
        time: Date.now(),
        eligible: activeKeys.size === 0 && isEligibleViewportTarget(e.target, Core.getState())
      };
    }

    if (document.body?.classList?.contains('is-importing-url')) {
      if (e.target.closest?.('#menubar, #file-panel')) {
        e.preventDefault();
        e.stopPropagation();
      }
      return;
    }
    if (document.querySelector('#menubar .menu-item.open')) return;
    if (handleSideButtonPress(e)) return;

    // Mouse/double-click gestures are viewport actions, never over the file
    // panel, menubar/dropdowns, status bar, overlays, or viewport audio controls.
    if (isViewportUiTarget(e.target)) return;

    activeButtons.add(e.button);
    handleMouseButton(e);
  }, { capture: true });

  window.addEventListener('mouseup', (e) => {
    suppressSideButtonRelease(e);
    activeButtons.delete(e.button);
  });

  window.addEventListener('auxclick', (e) => {
    // Windows fires auxclick for side buttons on release; navigation is press-only.
    if (suppressSideButtonRelease(e)) return;
    if (e.button === 1 && !isViewportUiTarget(e.target) && findAction(Core.getState().config, DOUBLE_CLICK_COMBOS[1])) {
      e.preventDefault();
    }
  }, { capture: true });

  window.addEventListener('click', (e) => {
    if (document.body?.classList?.contains('is-importing-url') && e.target.closest?.('#menubar, #file-panel')) {
      e.preventDefault();
      e.stopPropagation();
    }
  }, { capture: true });

  // Buttons 0 (left), 1 (middle), and 2 (right) wait out a short window before
  // dispatching their single-button binding so a rapid second press can be
  // recognized as DoubleClick / DoubleMiddleClick / DoubleRightClick.
  // Side buttons (3/4) stay press-only in handleSideButtonPress.
  let clickState = { button: null, x: 0, y: 0, time: 0, timer: null };

  function clearClickTimer() {
    if (clickState.timer) {
      clearTimeout(clickState.timer);
      clickState.timer = null;
    }
  }

  function handleMouseButton(e) {
    const button = e.button;
    const doubleCombo = DOUBLE_CLICK_COMBOS[button];
    if (!doubleCombo) {
      handleShortcut(e);
      return;
    }

    const now = Date.now();
    const isDouble = activeKeys.size === 0
      && clickState.button === button
      && now - clickState.time < DOUBLE_CLICK_MS
      && Math.abs(e.clientX - clickState.x) < 8
      && Math.abs(e.clientY - clickState.y) < 8;

    if (isDouble) {
      clearClickTimer();
      clickState = { button: null, x: 0, y: 0, time: 0, timer: null };
      const state = Core.getState();
      const actionId = findAction(state.config, doubleCombo);
      if (actionId) {
        if (actionId === 'cmd-side-click-nav') {
          if (!isEligibleViewportTarget(e.target, state)) return;
          const vp = document.getElementById('viewport');
          const side = vp ? resolveViewportHalf(e.clientX, vp.getBoundingClientRect()) : null;
          if (!side) return;
          if (button === 2) suppressDoubleRightContextMenu();
          e.preventDefault();
          closeMenus();
          dispatchAction(actionId, { viewport: true, side });
          return;
        }
        if (button === 2) suppressDoubleRightContextMenu();
        e.preventDefault();
        closeMenus();
        dispatchAction(actionId);
      }
      return;
    }

    if (button === 1 && activeKeys.size === 0 && findAction(Core.getState().config, doubleCombo)) {
      // Prevent native middle-click autoscroll even if MouseMiddle is unbound from pan-drag.
      e.preventDefault();
    }

    const combo = formatKeysCombo(activeKeys, activeButtons);
    clearClickTimer();
    clickState = { button, x: e.clientX, y: e.clientY, time: now, timer: null };
    clickState.timer = setTimeout(() => {
      clickState.timer = null;
      const actionId = findAction(Core.getState().config, combo);
      if (actionId) {
        closeMenus();
        dispatchAction(actionId);
      }
    }, DOUBLE_CLICK_MS);
  }

  // Route wheel events through the keybind table so scroll bindings stay
  // remappable. Hold mode uses held modifiers. Toggle mode uses the latch.
  window.addEventListener('wheel', (e) => {
    if (e.deltaY === 0 || document.body?.classList?.contains('is-importing-url') || isWheelOverUI(e)) return;

    syncModifierKeys(e);
    const fileList = !!e.target.closest?.('#file-list');
    const config = Core.getState().config;
    const toggleMode = isToggleModifier(config);
    const keys = new Set(activeKeys);
    const scrollDir = e.deltaY < 0 ? 'ScrollUp' : 'ScrollDown';

    if (toggleMode && !fileList) {
      // Synthesize the primary toggle key to satisfy the bind matching.
      const primaryActiveKey = _cachedToggleKeysLower[0] || 'control';
      if (_toggleLatched) {
        keys.add(primaryActiveKey);
      } else {
        _cachedToggleKeysLower.forEach(k => keys.delete(k));
      }
    }
    // A held modifier used with the wheel is not a tap, including over the list.
    if (toggleMode && _cachedToggleKeysLower.some(k => activeKeys.has(k))) _toggleChordBroken = true;

    const combo = formatKeysCombo(keys, activeButtons, scrollDir);
    const actionId = findAction(config, combo);
    if (!actionId) return;
    const listNavigation = actionId === 'cmd-next' || actionId === 'cmd-prev';
    if (fileList !== listNavigation) return;

    e.preventDefault();
    closeMenus();
    dispatchAction(actionId, { wheel: true, fileList, clientX: e.clientX, clientY: e.clientY });
  }, { passive: false });
}
