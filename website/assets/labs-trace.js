(() => {
  'use strict';

  const section = document.getElementById('trace');
  if (!section) return;

  const rail = document.getElementById('trace-rail');
  const runButton = document.getElementById('trace-run');
  const log = document.getElementById('trace-log');
  const counter = document.getElementById('trace-counter');
  const abiLabel = document.getElementById('trace-abi-label');
  const abiTitle = document.getElementById('trace-abi-title');
  const abiCopy = document.getElementById('trace-abi-copy');
  const abiPoints = document.getElementById('trace-points');
  const abiButtons = Array.from(section.querySelectorAll('[data-abi]'));
  const stages = Array.from(section.querySelectorAll('.trace-node'));

  if (!rail || !runButton || !log || !counter || !abiLabel || !abiTitle || !abiCopy || !abiPoints) {
    return;
  }

  const reducedMotion = window.matchMedia('(prefers-reduced-motion: reduce)');
  const runLabel = runButton.querySelector('span');
  const stageDelay = 650;
  const logStart = '$ trace write(1, "hello\\n", 6)';

  const abis = {
    linux: {
      key: 'linux',
      title: 'Linux',
      copy: 'The broadest path. Linux syscall numbers are handled directly; coverage is partial and some handlers are stubs. A 180/180 number audit against musl is recorded in the changelog.',
      points: [
        'entry through the Linux register contract',
        'dispatch to `linux::handle`',
        'subsystem work: fd, mm, process',
        'result returned to userspace'
      ],
      stageLogs: [
        ['[entry] trap frame captured', '[abi] kind=linux'],
        ['[classify] ABI kind resolved'],
        ['[dispatch] linux::handle'],
        ['[handler] write(1, "hello\\n", 6)', '[subsystem] console fd 1 → 6 bytes queued'],
        ['[return] 6 bytes']
      ]
    },
    redox: {
      key: 'redox',
      title: 'Redox',
      copy: 'The Redox-style plugin is thin: most syscall numbers delegate to the Linux handlers. SYS_FMAP is the notable special path.',
      points: [
        'ABI-tagged request',
        'dispatch to `redox::handle`',
        'most numbers delegate to Linux',
        'FMAP gets special handling'
      ],
      stageLogs: [
        ['[entry] trap frame captured', '[abi] kind=redox'],
        ['[classify] ABI kind resolved'],
        ['[dispatch] redox::handle'],
        ['[redox] write → delegate linux', '[subsystem] console path resolved'],
        ['[return] 6 bytes']
      ]
    },
    ziqa: {
      key: 'ziqa',
      title: 'ZiqaNative',
      copy: 'The first-class interface for YOU OS userspace. Capability handles are part of the design; the interface is still research-grade.',
      points: [
        'ABI-tagged request',
        'dispatch to `ziqa::handle`',
        'capability handle check',
        'native result returned'
      ],
      stageLogs: [
        ['[entry] trap frame captured', '[abi] kind=ziqa_native'],
        ['[classify] ABI kind resolved'],
        ['[dispatch] ziqa::handle'],
        ['[capability] console handle granted', '[handler] write → 6 bytes'],
        ['[return] 6 bytes']
      ]
    }
  };

  let currentAbi = 'linux';
  let running = false;
  let runToken = 0;
  let timers = [];

  const clearTimers = () => {
    timers.forEach((timer) => window.clearTimeout(timer));
    timers = [];
  };

  const later = (callback, delay) => {
    const timer = window.setTimeout(callback, delay);
    timers.push(timer);
  };

  const makePoint = (text) => {
    const item = document.createElement('li');
    const parts = text.split('`');
    parts.forEach((part, index) => {
      if (index % 2 === 1) {
        const code = document.createElement('code');
        code.textContent = part;
        item.appendChild(code);
      } else if (part) {
        item.appendChild(document.createTextNode(part));
      }
    });
    return item;
  };

  const renderAbi = (key) => {
    const abi = abis[key] || abis.linux;
    currentAbi = abi.key;
    abiLabel.textContent = abi.key === 'ziqa' ? 'ziqa native' : abi.key;
    abiTitle.textContent = abi.title;
    abiCopy.textContent = abi.copy;
    abiPoints.replaceChildren(...abi.points.map(makePoint));

    abiButtons.forEach((button) => {
      button.setAttribute('aria-pressed', String(button.dataset.abi === abi.key));
    });
  };

  const setStage = (index, finished) => {
    stages.forEach((stage, stageIndex) => {
      stage.classList.toggle('is-done', stageIndex < index || Boolean(finished));
      stage.classList.toggle('is-active', stageIndex === index && !finished);
    });
    rail.style.setProperty('--trace-progress', `${index * 25}%`);
    counter.textContent = finished ? 'complete' : `${String(index + 1).padStart(2, '0')}/05`;
  };

  const appendLog = (line) => {
    log.textContent += `\n${line}`;
  };

  const resetVisuals = () => {
    stages.forEach((stage) => stage.classList.remove('is-active', 'is-done'));
    rail.style.setProperty('--trace-progress', '0%');
    counter.textContent = 'idle';
    log.textContent = `${logStart}\nwaiting for run …`;
  };

  const finishRun = (token, abi) => {
    if (token !== runToken) return;

    abi.stageLogs.forEach((lines) => {
      lines.forEach((line) => {
        if (!log.textContent.includes(line)) appendLog(line);
      });
    });
    appendLog('trace complete · simulated');

    setStage(stages.length - 1, true);
    running = false;
    runButton.disabled = false;
    runButton.removeAttribute('aria-busy');
    if (runLabel) runLabel.textContent = 'Run trace';
    abiButtons.forEach((button) => {
      button.disabled = false;
    });
    timers = [];
  };

  const runReduced = (token, abi) => {
    if (token !== runToken) return;
    log.textContent = logStart;
    abi.stageLogs.forEach((lines) => lines.forEach(appendLog));
    appendLog('trace complete · simulated');
    setStage(stages.length - 1, true);
    running = false;
    runButton.disabled = false;
    runButton.removeAttribute('aria-busy');
    if (runLabel) runLabel.textContent = 'Run trace';
    abiButtons.forEach((button) => {
      button.disabled = false;
    });
  };

  const runTrace = () => {
    if (running) return;

    running = true;
    const token = ++runToken;
    const abi = abis[currentAbi] || abis.linux;

    clearTimers();
    resetVisuals();
    runButton.disabled = true;
    runButton.setAttribute('aria-busy', 'true');
    if (runLabel) runLabel.textContent = 'Running…';
    abiButtons.forEach((button) => {
      button.disabled = true;
    });

    if (reducedMotion.matches) {
      runReduced(token, abi);
      return;
    }

    abi.stageLogs.forEach((lines, index) => {
      later(() => {
        if (token !== runToken) return;
        lines.forEach(appendLog);
        setStage(index, false);
      }, index * stageDelay);
    });

    later(() => finishRun(token, abi), stages.length * stageDelay);
  };

  abiButtons.forEach((button) => {
    button.addEventListener('click', () => {
      if (running) return;
      renderAbi(button.dataset.abi);
      resetVisuals();
    });
  });

  runButton.addEventListener('click', runTrace);

  renderAbi(currentAbi);
})();
