(function () {
  'use strict';

  var walkBtn = document.getElementById('mem-walk');
  var allocBtn = document.getElementById('mem-alloc');
  var frameMap = document.getElementById('frame-map');
  var frameStat = document.getElementById('frame-stat');
  var memLog = document.getElementById('mem-log');
  var memState = document.getElementById('mem-state');
  var ptFrame = document.getElementById('pt-frame');
  var ptWalk = document.getElementById('pt-walk');
  var levels = ptWalk ? Array.prototype.slice.call(ptWalk.querySelectorAll('.pt-level')) : [];

  if (!walkBtn || !allocBtn || !frameMap || !frameStat || !memLog || !levels.length) return;

  var ADDRESS = 0x00007FABCDEF1234n;
  var FRAME_BASE = 0x1E4A0000n;
  var FRAME_SIZE = 0x1000n;
  var FRAME_COUNT = 64;
  var WALK_MS = 450;
  var reduceMotion = window.matchMedia ? window.matchMedia('(prefers-reduced-motion: reduce)') : { matches: false };

  var indices = [39n, 30n, 21n, 12n].map(function (shift) {
    return Number((ADDRESS >> shift) & 0x1FFn);
  });

  var levelNames = ['PML4', 'PDPT', 'PD', 'PT'];
  var state = new Array(FRAME_COUNT);
  var cells = [];
  var logLines = memLog.textContent.split('\n');
  var busy = false;
  var walkRun = 0;

  for (var i = 0; i < FRAME_COUNT; i += 1) {
    state[i] = i < 5 ? 'kernel' : i <= 16 ? 'used' : 'free';
  }

  function hexWord(value) {
    var raw = value.toString(16).toUpperCase().padStart(8, '0');
    return '0x' + raw.slice(0, 4) + '_' + raw.slice(4);
  }

  function hexIndex(value) {
    return '0x' + value.toString(16).toUpperCase().padStart(2, '0');
  }

  function frameAddress(index) {
    return FRAME_BASE + BigInt(index) * FRAME_SIZE;
  }

  function freeCount() {
    return state.filter(function (value) { return value === 'free'; }).length;
  }

  function renderLog() {
    memLog.textContent = logLines.join('\n');
  }

  function pushLog(line) {
    logLines.push(line);
    if (logLines.length > 16) logLines = logLines.slice(logLines.length - 16);
    renderLog();
  }

  function setState(value) {
    if (memState) memState.textContent = value;
  }

  function paintCell(index) {
    var cell = cells[index];
    if (!cell) return;
    cell.className = 'frame-cell is-' + state[index];
    cell.title = 'frame ' + String(index).padStart(2, '0') + ' · ' + state[index];
  }

  function updateFrameStats() {
    var free = freeCount();
    frameStat.textContent = free + ' free / ' + FRAME_COUNT;
    frameMap.setAttribute('aria-label', 'Simulated physical frame map with ' + free + ' free frames out of ' + FRAME_COUNT);
  }

  function buildFrameMap() {
    var fragment = document.createDocumentFragment();
    for (var n = 0; n < FRAME_COUNT; n += 1) {
      var cell = document.createElement('span');
      cell.className = 'frame-cell is-' + state[n];
      cell.setAttribute('aria-hidden', 'true');
      cell.title = 'frame ' + String(n).padStart(2, '0') + ' · ' + state[n];
      cells.push(cell);
      fragment.appendChild(cell);
    }
    frameMap.textContent = '';
    frameMap.appendChild(fragment);
    updateFrameStats();
  }

  function resetLevels() {
    levels.forEach(function (level) {
      level.classList.remove('is-active', 'is-done');
    });
  }

  function markLevel(index, stateName) {
    var level = levels[index];
    if (!level) return;
    if (stateName === 'active') level.classList.add('is-active');
    if (stateName === 'done') {
      level.classList.remove('is-active');
      level.classList.add('is-done');
    }
  }

  function takeFreeFrame() {
    for (var n = 0; n < FRAME_COUNT; n += 1) {
      if (state[n] === 'free') return n;
    }
    return -1;
  }

  function mapFrame() {
    var frame = takeFreeFrame();
    if (frame < 0) {
      pushLog('frame unavailable · no free frame for mapping');
      return null;
    }
    var address = frameAddress(frame);
    state[frame] = 'used';
    paintCell(frame);
    updateFrameStats();
    ptFrame.textContent = hexWord(address);
    pushLog('frame ' + hexWord(address) + ' · 4 KiB page · offset 0x234');
    return address;
  }

  function finishWalk(run, mappedAddress) {
    if (run !== walkRun) return;
    levels.forEach(function (level) {
      level.classList.remove('is-active');
      level.classList.add('is-done');
    });
    if (mappedAddress) {
      pushLog('mapping present · simulation only · free ' + freeCount() + '/' + FRAME_COUNT);
    }
    setState('mapped');
    ptWalk.setAttribute('aria-busy', 'false');
    walkBtn.disabled = false;
    allocBtn.disabled = false;
    busy = false;
    window.setTimeout(function () {
      if (run === walkRun && !busy) setState('idle');
    }, 900);
  }

  function walkInstant() {
    var run = ++walkRun;
    resetLevels();
    logLines = ['$ walk 0x0000_7FAB_CDEF_1234'];
    renderLog();
    setState('walking');
    levels.forEach(function (level) { level.classList.add('is-done'); });
    for (var n = 0; n < 4; n += 1) {
      pushLog(levelNames[n] + '[' + indices[n] + '] → entry present');
    }
    var mappedAddress = mapFrame();
    finishWalk(run, mappedAddress);
  }

  function startWalk() {
    if (busy) return;

    if (reduceMotion.matches) {
      walkInstant();
      return;
    }

    busy = true;
    var run = ++walkRun;
    resetLevels();
    logLines = ['$ walk 0x0000_7FAB_CDEF_1234'];
    renderLog();
    setState('walking');
    walkBtn.disabled = true;
    allocBtn.disabled = true;
    ptWalk.setAttribute('aria-busy', 'true');

    var step = 0;
    var mappedAddress = null;

    function advance() {
      if (run !== walkRun) return;
      if (step >= levels.length) {
        finishWalk(run, mappedAddress);
        return;
      }

      markLevel(step, 'active');
      if (step < 4) {
        pushLog(levelNames[step] + '[' + indices[step] + '] → entry present');
      } else {
        mappedAddress = mapFrame();
      }

      window.setTimeout(function () {
        if (run !== walkRun) return;
        markLevel(step, 'done');
        step += 1;
        advance();
      }, WALK_MS);
    }

    advance();
  }

  function allocatePage() {
    var frame = takeFreeFrame();
    if (frame < 0) {
      pushLog('$ alloc 1 page');
      pushLog('no free frames · allocation refused');
      setState('full');
      return;
    }

    var address = frameAddress(frame);
    state[frame] = 'used';
    paintCell(frame);
    updateFrameStats();
    pushLog('$ alloc 1 page');
    pushLog('allocated frame ' + hexWord(address) + ' · free ' + freeCount() + '/' + FRAME_COUNT);
    setState('allocated');
    window.setTimeout(function () {
      if (!busy) setState('idle');
    }, 900);
  }

  buildFrameMap();
  indices.forEach(function (index, position) {
    var field = document.getElementById('pt-' + ['pml4', 'pdpt', 'pd', 'pt'][position]);
    if (field) field.textContent = hexIndex(index);
  });
  if (ptFrame) ptFrame.textContent = '0x1E4A_0000';

  walkBtn.addEventListener('click', startWalk);
  allocBtn.addEventListener('click', allocatePage);
})();
