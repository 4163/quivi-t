import assert from 'node:assert/strict';
import {
  ACTION_MAP,
  ACTION_REGISTRY,
  CATEGORIES,
  DEFAULT_KEYBINDS,
  dispatch
} from '../src/js/services/actions.js';
import { DOUBLE_CLICK_COMBOS, DOUBLE_CLICK_MS, normalizeCombo } from '../src/js/services/keyCombo.js';
import { DOUBLE_MOUSE_CLICK_BINDS, DOUBLE_MOUSE_CLICK_ONLY_ACTIONS } from '../src/js/services/keybindDomain.js';
import { mergeConfig } from '../src/js/keybinds.js';

describe('Actions registry and keybindings', () => {
  describe('ACTION_REGISTRY integrity', () => {
    it('contains unique actions with required properties', () => {
      assert.ok(Array.isArray(ACTION_REGISTRY));
      assert.ok(ACTION_REGISTRY.length > 20);

      const seenIds = new Set();

      for (const action of ACTION_REGISTRY) {
        assert.ok(typeof action.id === 'string' && action.id.startsWith('cmd-'), `Invalid action id: ${action.id}`);
        assert.ok(!seenIds.has(action.id), `Duplicate action id detected: ${action.id}`);
        seenIds.add(action.id);

        assert.ok(typeof action.label === 'string' && action.label.length > 0, `Missing label for ${action.id}`);
        if (action.category) {
          assert.ok(typeof action.category === 'string' && action.category.length > 0);
        }
        assert.ok(typeof action.run === 'function', `Missing run function for ${action.id}`);
      }
    });

    it('contains all expected core command categories', () => {
      const categoryNames = CATEGORIES.map(c => c.name);
      assert.ok(categoryNames.includes('Navigation'));
      assert.ok(categoryNames.includes('View'));
      assert.ok(categoryNames.includes('Zoom'));
      assert.ok(categoryNames.includes('Pan'));
      assert.ok(categoryNames.includes('Rotation'));
      assert.ok(categoryNames.includes('Window & UI'));
      assert.ok(categoryNames.includes('File Operations'));
    });
  });

  describe('default keybinding mappings', () => {
    it('maps registered actions to valid key combo strings', () => {
      assert.ok(typeof DEFAULT_KEYBINDS === 'object');

      for (const [actionId, binds] of Object.entries(DEFAULT_KEYBINDS)) {
        assert.ok(Array.isArray(binds), `Keybinds for ${actionId} must be an array`);
        for (const bind of binds) {
          assert.ok(typeof bind === 'string');
          const normalized = normalizeCombo(bind);
          assert.ok(typeof normalized === 'string' && normalized.length > 0);
        }
      }
    });

    it('normalizes key combos according to keyCombo rules', () => {
      assert.equal(normalizeCombo('shift+ctrl+a'), 'Shift+Ctrl+a');
      assert.equal(normalizeCombo('alt+ctrl+z'), 'Alt+Ctrl+z');
      assert.equal(normalizeCombo('shift+arrowleft'), 'Shift+ArrowLeft');
      assert.equal(normalizeCombo('doubleclick'), 'DoubleClick');
      assert.equal(normalizeCombo('doublemiddleclick'), 'DoubleMiddleClick');
      assert.equal(normalizeCombo('doublerightclick'), 'DoubleRightClick');
      assert.equal(normalizeCombo('mouseback'), 'MouseBack');
      assert.equal(normalizeCombo('mouseforward'), 'MouseForward');

      assert.equal(DOUBLE_CLICK_MS, 300);
      assert.deepEqual({ ...DOUBLE_CLICK_COMBOS }, {
        0: 'DoubleClick',
        1: 'DoubleMiddleClick',
        2: 'DoubleRightClick',
      });
      assert.deepEqual([...DOUBLE_MOUSE_CLICK_BINDS], ['DoubleClick', 'DoubleMiddleClick', 'DoubleRightClick']);
      assert.ok(DOUBLE_MOUSE_CLICK_ONLY_ACTIONS.has('cmd-side-click-nav'));
    });

    it('defaults cmd-side-click-nav to DoubleMiddleClick and strips non-double-mouse binds', () => {
      assert.deepEqual(DEFAULT_KEYBINDS['cmd-side-click-nav'], ['DoubleMiddleClick']);
      assert.deepEqual(
        mergeConfig({ frontend_data: { keybinds: { 'cmd-side-click-nav': ['DoubleRightClick', 'MouseBack', 'Shift+DoubleRightClick', 'a'] } } })
          .frontend_data.keybinds['cmd-side-click-nav'],
        ['DoubleRightClick']
      );
      assert.deepEqual(
        mergeConfig({ frontend_data: { keybinds: { 'cmd-side-click-nav': [] } } })
          .frontend_data.keybinds['cmd-side-click-nav'],
        []
      );
    });

    it('binds manhwa to m with no default conflicts and leaves audio mute unassigned', () => {
      const byId = Object.fromEntries(ACTION_REGISTRY.map((a) => [a.id, a]));
      const asArray = (binds) => Array.isArray(binds) ? binds : [binds];
      assert.deepEqual(asArray(byId['cmd-toggle-audio'].defaultBinds), []);
      assert.deepEqual(asArray(byId['cmd-toggle-manhwa'].defaultBinds), ['m']);

      const seen = new Map();
      for (const action of ACTION_REGISTRY) {
        const binds = Array.isArray(action.defaultBinds) ? action.defaultBinds : [action.defaultBinds];
        for (const bind of binds) {
          const norm = normalizeCombo(bind);
          assert.ok(!seen.has(norm), `Default bind conflict: ${norm} on ${action.id} and ${seen.get(norm)}`);
          seen.set(norm, action.id);
        }
      }
    });
  });

  describe('dispatch function', () => {
    it('dispatches registered actions to context handlers', async () => {
      let fitModeSet = null;
      const fakeCtx = {
        Core: {
          setFitMode: (mode) => {
            fitModeSet = mode;
          }
        }
      };

      await dispatch('cmd-fit-width', null, fakeCtx);
      assert.equal(fitModeSet, 'width');

      await dispatch('cmd-fit-height', null, fakeCtx);
      assert.equal(fitModeSet, 'height');

      let searchFocused = false;
      const searchCtx = {
        focusFileSearch: () => { searchFocused = true; }
      };
      await dispatch('cmd-focus-file-search', null, searchCtx);
      assert.equal(searchFocused, true);
    });

    it('gracefully ignores unknown action IDs without throwing', async () => {
      await assert.doesNotReject(async () => {
        await dispatch('cmd-nonexistent-action-id', null, {});
      });
    });

    it('routes audio toggle to the strip coordinator when manhwa is active', async () => {
      let stripAnchor = null;
      let legacyMuted = false;
      const fakeCtx = {
        Core: { getState: () => ({ manhwaEnabled: true }) },
        getStripAnchorImgIdx: () => 4,
        ManhwaAudio: { toggleStripMute: (anchor) => { stripAnchor = anchor; } },
        ViewerAudio: { toggleAudioMute: () => { legacyMuted = true; } }
      };

      await dispatch('cmd-toggle-audio', null, fakeCtx);
      assert.equal(stripAnchor, 4);
      assert.equal(legacyMuted, false);

      fakeCtx.Core = { getState: () => ({ manhwaEnabled: false }) };
      await dispatch('cmd-toggle-audio', null, fakeCtx);
      assert.equal(legacyMuted, true);
    });

    it('routes navigation to navigateManhwa and pan/zoom to Viewer when manhwa is active', async () => {
      let manhwaNavDelta = 0;
      let coreNavigated = 0;
      let panCalls = [];
      let zoomCalls = [];
      let rotateCalled = false;
      let flipCalls = [];

      const fakeCtx = {
        Core: {
          getState: () => ({ manhwaEnabled: true }),
          navigate: (d) => { coreNavigated += d; }
        },
        keyboardPanStep: 72,
        navigateManhwa: (delta) => { manhwaNavDelta += delta; },
        Viewer: {
          panBy: (dx, dy) => { panCalls.push({ dx, dy }); },
          zoomAt: (d, x, y) => { zoomCalls.push({ d, x, y }); },
          zoomCenter: (d) => { zoomCalls.push({ d }); },
          setZoom: (z) => { zoomCalls.push({ z }); },
          rotate: () => { rotateCalled = true; },
          flipHorizontal: () => { flipCalls.push('x'); },
          flipVertical: () => { flipCalls.push('y'); }
        }
      };

      let pageStripDelta = 0;
      const pageStripCalls = [];
      fakeCtx.pageStrip = (...args) => {
        pageStripCalls.push(args);
        pageStripDelta += args[0];
      };

      // cmd-next / cmd-prev page the strip like PageDown / PageUp
      await dispatch('cmd-next', null, fakeCtx);
      assert.equal(pageStripDelta, 1);

      await dispatch('cmd-prev', null, fakeCtx);
      assert.equal(pageStripDelta, 0);
      assert.deepEqual(pageStripCalls, [[1], [-1]]);

      // cmd-side-click-nav opts into stayInStrip boundary clamping
      pageStripCalls.length = 0;
      await dispatch('cmd-side-click-nav', { viewport: true, side: 'right' }, fakeCtx);
      await dispatch('cmd-side-click-nav', { viewport: true, side: 'left' }, fakeCtx);
      assert.deepEqual(pageStripCalls, [[1, 1, { stayInStrip: true }], [-1, 1, { stayInStrip: true }]]);

      // Fallback with navigateManhwa
      const manhwaCalls = [];
      fakeCtx.navigateManhwa = (...args) => {
        manhwaCalls.push(args);
        manhwaNavDelta += args[0];
      };
      delete fakeCtx.pageStrip;
      await dispatch('cmd-next', null, fakeCtx);
      assert.equal(manhwaNavDelta, 1);

      await dispatch('cmd-prev', null, fakeCtx);
      assert.equal(manhwaNavDelta, 0);
      assert.deepEqual(manhwaCalls, [[1], [-1]]);

      manhwaCalls.length = 0;
      await dispatch('cmd-side-click-nav', { viewport: true, side: 'right' }, fakeCtx);
      await dispatch('cmd-side-click-nav', { viewport: true, side: 'left' }, fakeCtx);
      assert.deepEqual(manhwaCalls, [[1, { stayInStrip: true }], [-1, { stayInStrip: true }]]);

      // Fallback without navigateManhwa calls Core.navigate and centerListItem / alignListItemTop
      delete fakeCtx.navigateManhwa;
      let centeredIdx = -1;
      fakeCtx.centerListItem = (idx) => { centeredIdx = idx; };
      fakeCtx.Core.getState = () => ({ manhwaEnabled: true, index: 3 });
      await dispatch('cmd-next', null, fakeCtx);
      assert.equal(coreNavigated, 1);
      assert.equal(centeredIdx, 3);

      let alignedIdx = -1;
      fakeCtx.alignListItemTop = (idx) => { alignedIdx = idx; };
      await dispatch('cmd-next', null, fakeCtx);
      assert.equal(alignedIdx, 3);

      // Pan keys move pixels via Viewer.panBy
      await dispatch('cmd-pan-up', null, fakeCtx);
      await dispatch('cmd-pan-down', null, fakeCtx);
      await dispatch('cmd-pan-left', null, fakeCtx);
      await dispatch('cmd-pan-right', null, fakeCtx);
      assert.equal(panCalls.length, 4);
      assert.deepEqual(panCalls[0], { dx: 0, dy: 72 });
      assert.deepEqual(panCalls[1], { dx: 0, dy: -72 });
      assert.deepEqual(panCalls[2], { dx: 72, dy: 0 });
      assert.deepEqual(panCalls[3], { dx: -72, dy: 0 });

      // Zoom keys call Viewer zoom
      await dispatch('cmd-zoom-in', null, fakeCtx);
      await dispatch('cmd-zoom-out', null, fakeCtx);
      await dispatch('cmd-zoom-100', null, fakeCtx);
      assert.equal(zoomCalls.length, 3);

      // Rotation is guarded, but flips are unforwarded in manhwa mode
      await dispatch('cmd-rotate-ccw', null, fakeCtx);
      await dispatch('cmd-rotate-cw', null, fakeCtx);
      assert.equal(rotateCalled, false);

      await dispatch('cmd-flip-horizontal', null, fakeCtx);
      await dispatch('cmd-flip-vertical', null, fakeCtx);
      assert.deepEqual(flipCalls, ['x', 'y']);

      // Fit modes, filters, and scalers work in manhwa mode; rotation remains guarded
      let fitCalled = [];
      let filterCalled = [];
      let scalingCalls = [];
      fakeCtx.Core.setFitMode = (m) => { fitCalled.push(m); };
      fakeCtx.Core.setActiveFilter = (f) => { filterCalled.push(f); };
      fakeCtx.Core.setScalingMode = (m) => { scalingCalls.push(m); };

      await dispatch('cmd-fit-width', null, fakeCtx);
      await dispatch('cmd-fit-none', null, fakeCtx);
      assert.deepEqual(fitCalled, ['width', 'none']);

      await dispatch('cmd-filter-off', null, fakeCtx);
      await dispatch('cmd-toggle-anime4k-filter', null, fakeCtx);
      await dispatch('cmd-toggle-crt-filter', null, fakeCtx);
      await dispatch('cmd-toggle-phosphor-filter', null, fakeCtx);
      await dispatch('cmd-toggle-scanlines-filter', null, fakeCtx);
      assert.deepEqual(filterCalled, [null, 'anime4k', 'crt', 'phosphor', 'scanlines']);

      await dispatch('cmd-scale-lanczos', null, fakeCtx);
      await dispatch('cmd-scale-none', null, fakeCtx);
      await dispatch('cmd-scale-bilinear', null, fakeCtx);
      assert.deepEqual(scalingCalls, ['lanczos', 'none', 'bilinear']);
    });

    it('routes to standard handlers when manhwa is inactive', async () => {
      let coreNavigated = 0;
      let panByDeltas = [];

      const fakeCtx = {
        Core: {
          getState: () => ({ manhwaEnabled: false }),
          navigate: (d) => { coreNavigated += d; }
        },
        keyboardPanStep: 50,
        Viewer: {
          panBy: (dx, dy) => { panByDeltas.push({ dx, dy }); }
        }
      };

      await dispatch('cmd-next', null, fakeCtx);
      assert.equal(coreNavigated, 1);

      await dispatch('cmd-prev', null, fakeCtx);
      assert.equal(coreNavigated, 0);

      await dispatch('cmd-pan-up', null, fakeCtx);
      assert.deepEqual(panByDeltas.pop(), { dx: 0, dy: 50 });

      await dispatch('cmd-pan-down', null, fakeCtx);
      assert.deepEqual(panByDeltas.pop(), { dx: 0, dy: -50 });
    });

    it('bypasses favorites and library focus hijack when payload.viewport is true', async () => {
      let coreNavigated = 0;
      let favoriteNavigated = 0;
      let libraryNavigated = 0;
      const fakeCtx = {
        Core: {
          getState: () => ({ manhwaEnabled: false }),
          navigate: (d) => { coreNavigated += d; }
        },
        isFavoritesFocused: () => true,
        isLibraryFocused: () => true,
        navigateHighlightedFavorite: (d) => { favoriteNavigated += d; },
        navigateHighlightedLibrary: (d) => { libraryNavigated += d; }
      };

      assert.equal(ACTION_MAP.get('cmd-next').owner(fakeCtx, { viewport: true }), 'main');
      assert.equal(ACTION_MAP.get('cmd-prev').owner(fakeCtx, { viewport: true }), 'main');
      assert.equal(ACTION_MAP.get('cmd-next').owner(fakeCtx, null), 'window');

      await dispatch('cmd-next', { viewport: true }, fakeCtx);
      await dispatch('cmd-prev', { viewport: true }, fakeCtx);
      assert.equal(coreNavigated, 0);
      assert.equal(favoriteNavigated, 0);
      assert.equal(libraryNavigated, 0);

      await dispatch('cmd-next', { viewport: true }, fakeCtx);
      assert.equal(coreNavigated, 1);
      assert.equal(favoriteNavigated, 0);
      assert.equal(libraryNavigated, 0);

      await dispatch('cmd-side-click-nav', { viewport: true, side: 'left' }, fakeCtx);
      assert.equal(coreNavigated, 0);
      await dispatch('cmd-side-click-nav', { viewport: true, side: 'right' }, fakeCtx);
      assert.equal(coreNavigated, 1);
      await dispatch('cmd-side-click-nav', { viewport: true, side: null }, fakeCtx);
      assert.equal(coreNavigated, 1);
      assert.equal(favoriteNavigated, 0);
      assert.equal(libraryNavigated, 0);
    });
  });
});
