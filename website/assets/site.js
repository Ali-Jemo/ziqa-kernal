/* ZiqaKernel site — global chrome, atlas, build console, shell, motion */
(function () {
  'use strict';

  var root = document.documentElement;
  var reducedMotion = window.matchMedia('(prefers-reduced-motion: reduce)');
  var finePointer = window.matchMedia('(pointer: fine)');

  /* ── Theme ────────────────────────────────────────────────── */

  var themeBtn = document.getElementById('theme-toggle');

  function applyTheme(theme) {
    if (theme === 'dark') root.dataset.theme = 'dark';
    else root.dataset.theme = 'light';
    if (themeBtn) {
      themeBtn.setAttribute('aria-pressed', String(theme === 'dark'));
      themeBtn.setAttribute('aria-label', theme === 'dark' ? 'Switch to light theme' : 'Switch to dark theme');
    }
  }

  applyTheme(root.dataset.theme === 'dark' ? 'dark' : 'light');

  if (themeBtn) {
    themeBtn.addEventListener('click', function () {
      var next = root.dataset.theme === 'dark' ? 'light' : 'dark';
      applyTheme(next);
      try { localStorage.setItem('ziqa-theme', next); } catch (e) {}
    });
  }

  /* ── Mobile navigation ────────────────────────────────────── */

  var menuBtn = document.getElementById('menu-btn');
  var navLinks = document.getElementById('nav-links');

  function setMenu(open) {
    if (!menuBtn || !navLinks) return;
    navLinks.classList.toggle('nav-open', open);
    menuBtn.setAttribute('aria-expanded', String(open));
    menuBtn.setAttribute('aria-label', open ? 'Close menu' : 'Open menu');
  }

  if (menuBtn) {
    menuBtn.addEventListener('click', function () {
      setMenu(menuBtn.getAttribute('aria-expanded') !== 'true');
    });
  }

  if (navLinks) {
    navLinks.querySelectorAll('a').forEach(function (link) {
      link.addEventListener('click', function () { setMenu(false); });
    });
  }

  document.addEventListener('keydown', function (event) {
    if (event.key === 'Escape') setMenu(false);
  });

  /* ── Scroll progress + active section ─────────────────────── */

  var progress = document.getElementById('scroll-progress');
  var scrollQueued = false;

  function paintScroll() {
    scrollQueued = false;
    var max = document.documentElement.scrollHeight - window.innerHeight;
    var pct = max > 0 ? Math.min(1, Math.max(0, window.scrollY / max)) : 0;
    if (progress) progress.style.width = (pct * 100).toFixed(2) + '%';
  }

  window.addEventListener('scroll', function () {
    if (!scrollQueued) {
      scrollQueued = true;
      window.requestAnimationFrame(paintScroll);
    }
  }, { passive: true });
  paintScroll();

  var navAnchors = navLinks ? Array.prototype.slice.call(navLinks.querySelectorAll('a[href^="#"]')) : [];
  var watched = navAnchors.map(function (a) {
    return { link: a, section: document.querySelector(a.getAttribute('href')) };
  }).filter(function (item) { return item.section; });

  if ('IntersectionObserver' in window && watched.length) {
    var visibleSections = new Set();
    var navObserver = new IntersectionObserver(function (entries) {
      entries.forEach(function (entry) {
        if (entry.isIntersecting) visibleSections.add(entry.target);
        else visibleSections.delete(entry.target);
      });
      var current = watched.filter(function (item) { return visibleSections.has(item.section); })[0] || null;
      watched.forEach(function (item) {
        var on = item === current;
        item.link.classList.toggle('is-current', on);
        if (on) item.link.setAttribute('aria-current', 'location');
        else item.link.removeAttribute('aria-current');
      });
    }, { rootMargin: '-42% 0px -52% 0px', threshold: 0 });
    watched.forEach(function (item) { navObserver.observe(item.section); });
  }

  /* ── Exploded stack: pointer tilt + layer inspection ─────── */

  var stage = document.getElementById('stack-stage');
  var iso = document.getElementById('stack-iso');
  var layerName = document.getElementById('layer-name');
  var layerDesc = document.getElementById('layer-desc');
  var layers = Array.prototype.slice.call(document.querySelectorAll('.stack-layer'));

  function resetTilt() {
    if (!iso) return;
    iso.style.setProperty('--tilt-x', '0deg');
    iso.style.setProperty('--tilt-y', '0deg');
  }

  if (stage && iso && finePointer.matches && !reducedMotion.matches) {
    stage.addEventListener('pointermove', function (event) {
      var rect = stage.getBoundingClientRect();
      var x = (event.clientX - rect.left) / rect.width - 0.5;
      var y = (event.clientY - rect.top) / rect.height - 0.5;
      iso.style.setProperty('--tilt-y', (x * 3.2).toFixed(2) + 'deg');
      iso.style.setProperty('--tilt-x', (-y * 2.6).toFixed(2) + 'deg');
    });
    stage.addEventListener('pointerleave', resetTilt);
  }

  function selectLayer(layer) {
    if (!layer) return;
    layers.forEach(function (item) { item.classList.toggle('is-active', item === layer); });
    if (layerName) layerName.textContent = layer.dataset.name || '';
    if (layerDesc) layerDesc.textContent = layer.dataset.desc || '';
  }

  layers.forEach(function (layer) {
    layer.addEventListener('click', function () { selectLayer(layer); });
    layer.addEventListener('focus', function () { selectLayer(layer); });
    layer.addEventListener('keydown', function (event) {
      if (event.key === 'Enter' || event.key === ' ') {
        event.preventDefault();
        selectLayer(layer);
      }
    });
  });

  selectLayer(layers.filter(function (layer) { return layer.dataset.layer === '2'; })[0] || layers[0]);

  /* ── Subsystem atlas ──────────────────────────────────────── */

  var MODULES = {
    memory: {
      code: 'MM / 01', title: 'Memory management', status: 'verified',
      desc: 'Frame allocation from the boot handoff, four-level page tables, demand paging, copy-on-write and the kernel heap. LZ4 page compression exists; measured savings are not claimed.',
      source: 'src/memory/', evidence: 'boot suite + recorded boots',
      link: 'https://github.com/jemo/my-os-reorganized/blob/main/docs/PHYSICAL_MEMORY.md',
      linkText: 'Physical memory notes', ghost: 'MM'
    },
    scheduler: {
      code: 'SCH / 02', title: 'Scheduler', status: 'verified',
      desc: 'CFS-style vruntime ready set with priority-weighted charging. Context switching, sleep and yield are exercised in boot; runtime SMP scheduling is not.',
      source: 'src/process/', evidence: 'boot suite + priority commit',
      link: 'https://github.com/jemo/my-os-reorganized/blob/main/conductor/ZIQA_KERNEL_ROADMAP.md',
      linkText: 'Kernel roadmap', ghost: 'SCH'
    },
    ipc: {
      code: 'IPC / 03', title: 'IPC + shared memory', status: 'verified',
      desc: 'Channel-based IPC, shared-memory regions and event channels. The recorded layout uses a 16 MiB shared-memory stride. Channel 0 is reserved.',
      source: 'src/ipc/', evidence: 'pipe and shm tests',
      link: 'https://github.com/jemo/my-os-reorganized/tree/main/src/ipc',
      linkText: 'IPC source', ghost: 'IPC'
    },
    elf: {
      code: 'ELF / 04', title: 'ELF loader', status: 'verified',
      desc: 'PT_LOAD mapping, BSS zeroing, demand paging and stack setup. A dynamic musl binary has been loaded in a recorded GUI session.',
      source: 'src/abi/', evidence: 'loaded ELF + boot tests',
      link: 'https://github.com/jemo/my-os-reorganized/tree/main/src/abi',
      linkText: 'ELF + ABI source', ghost: 'ELF'
    },
    abi: {
      code: 'ABI / 05', title: 'ABI router', status: 'verified',
      desc: 'Linux, Redox-style and ZiqaNative plugins behind one dispatcher. Linux coverage is partial; WASM is feature-gated and runs in ring 0.',
      source: 'src/abi/', evidence: 'boot + probe suites',
      link: 'https://github.com/jemo/my-os-reorganized/blob/main/conductor/SYSCALLS.md',
      linkText: 'Syscall table', ghost: 'ABI'
    },
    vfs: {
      code: 'VFS / 06', title: 'Filesystem', status: 'experimental',
      desc: 'Hierarchical VFS with FAT32 read/write, ZiqaFS wiring and ramfs. There is no page cache; some paths are still stubs.',
      source: 'src/fs/', evidence: 'FAT mounted in recorded runs',
      link: 'https://github.com/jemo/my-os-reorganized/tree/main/src/fs',
      linkText: 'Filesystem source', ghost: 'VFS'
    },
    gui: {
      code: 'GUI / 07', title: 'Compositor + shell', status: 'experimental',
      desc: 'The YOU Shell live path is real; the kernel compositor and ZDP are separate paths. GTK and VNC are host display runners, not the OS.',
      source: 'gui/', evidence: 'BGA session · 59–60 fps samples',
      link: 'https://github.com/jemo/my-os-reorganized/blob/main/gui/LIVE_PATH.md',
      linkText: 'GUI live path', ghost: 'GUI'
    },
    net: {
      code: 'NET / 08', title: 'Networking', status: 'experimental',
      desc: 'Ferrite’s patched smoltcp 0.14 fork, a VirtIO NIC, TCP/UDP and QEMU user networking. Not a complete network-stack claim.',
      source: 'src/net/', evidence: 'network tests in boot suite',
      link: 'https://github.com/jemo/my-os-reorganized/tree/main/third_party/ferrite',
      linkText: 'Ferrite source', ghost: 'NET'
    },
    wayland: {
      code: 'WLY / 09', title: 'Wayland', status: 'experimental',
      desc: 'In-kernel Wayland server. A smoke client presented to a shell surface; Weston has bring-up history and Hyprland remains a target.',
      source: 'src/wayland/', evidence: 'wlsmoke recorded',
      link: 'https://github.com/jemo/my-os-reorganized/blob/main/gui/README.md',
      linkText: 'GUI overview', ghost: 'WLY'
    },
    ai: {
      code: 'AI / 10', title: 'Local AI bridge', status: 'experimental',
      desc: 'ai <question> routes to Ollama over QEMU user networking. Output is printed, never executed. No live transcript is checked in.',
      source: 'tools/local_ai_bridge.py', evidence: 'code path complete',
      link: 'https://github.com/jemo/my-os-reorganized/blob/main/tools/local_ai_bridge.py',
      linkText: 'Bridge source', ghost: 'AI'
    },
    usb: {
      code: 'USB / 11', title: 'USB + audio', status: 'experimental',
      desc: 'xHCI and USB mass-storage round-trip are asserted by make test. HID code exists; HDA audio has no verified PCM path.',
      source: 'src/drivers/', evidence: 'USB test asserted in make test',
      link: 'https://github.com/jemo/my-os-reorganized/tree/main/src/drivers',
      linkText: 'Driver source', ghost: 'USB'
    },
    smp: {
      code: 'SMP / 12', title: 'Multicore', status: 'unverified',
      desc: 'Multi-core bring-up code exists, but the observed boot used one CPU. Runtime SMP support is not verified.',
      source: 'src/arch/x86_64/smp.rs', evidence: '1 CPU in recorded boot',
      link: 'https://github.com/jemo/my-os-reorganized/blob/main/src/arch/x86_64/smp.rs',
      linkText: 'SMP source', ghost: 'SMP'
    }
  };

  var moduleButtons = Array.prototype.slice.call(document.querySelectorAll('.module[data-module]'));
  var inspector = {
    code: document.getElementById('inspector-code'),
    status: document.getElementById('inspector-status'),
    title: document.getElementById('inspector-title'),
    desc: document.getElementById('inspector-desc'),
    source: document.getElementById('inspector-source'),
    evidence: document.getElementById('inspector-evidence'),
    link: document.getElementById('inspector-link'),
    ghost: document.querySelector('.inspector-ghost')
  };

  function inspectModule(key) {
    var data = MODULES[key];
    if (!data) return;
    if (inspector.code) inspector.code.textContent = data.code;
    if (inspector.status) {
      inspector.status.className = 'status-pill is-' + data.status;
      inspector.status.textContent = data.status;
    }
    if (inspector.title) inspector.title.textContent = data.title;
    if (inspector.desc) inspector.desc.textContent = data.desc;
    if (inspector.source) inspector.source.textContent = data.source;
    if (inspector.evidence) inspector.evidence.textContent = data.evidence;
    if (inspector.link) {
      inspector.link.href = data.link;
      inspector.link.textContent = data.linkText;
      var icon = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
      icon.setAttribute('class', 'icon');
      icon.setAttribute('aria-hidden', 'true');
      var use = document.createElementNS('http://www.w3.org/2000/svg', 'use');
      use.setAttribute('href', '#i-external');
      icon.appendChild(use);
      inspector.link.appendChild(document.createTextNode(' '));
      inspector.link.appendChild(icon);
    }
    if (inspector.ghost) inspector.ghost.dataset.ghost = data.ghost;
    moduleButtons.forEach(function (btn) {
      var on = btn.dataset.module === key;
      btn.classList.toggle('is-selected', on);
      btn.setAttribute('aria-pressed', String(on));
    });
  }

  moduleButtons.forEach(function (btn) {
    btn.addEventListener('click', function () { inspectModule(btn.dataset.module); });
  });

  if (moduleButtons.length) inspectModule('memory');

  /* ── Build tabs ───────────────────────────────────────────── */

  var tabs = Array.prototype.slice.call(document.querySelectorAll('.code-tab[data-tab]'));

  function activateTab(tab, focus) {
    if (!tab) return;
    var name = tab.dataset.tab;
    tabs.forEach(function (item) {
      var on = item === tab;
      item.classList.toggle('is-active', on);
      item.setAttribute('aria-selected', String(on));
      item.tabIndex = on ? 0 : -1;
    });
    document.querySelectorAll('.code-pane').forEach(function (pane) {
      var on = pane.id === 'pane-' + name;
      pane.classList.toggle('is-active', on);
      pane.hidden = !on;
    });
    if (focus) tab.focus();
  }

  tabs.forEach(function (tab, index) {
    tab.addEventListener('click', function () { activateTab(tab); });
    tab.addEventListener('keydown', function (event) {
      if (event.key !== 'ArrowRight' && event.key !== 'ArrowLeft') return;
      event.preventDefault();
      var delta = event.key === 'ArrowRight' ? 1 : -1;
      activateTab(tabs[(index + delta + tabs.length) % tabs.length], true);
    });
  });

  if (tabs.length) activateTab(tabs[0]);

  /* ── Copy buttons ─────────────────────────────────────────── */

  function fallbackCopy(text) {
    var area = document.createElement('textarea');
    area.value = text;
    area.setAttribute('readonly', '');
    area.style.position = 'fixed';
    area.style.left = '-9999px';
    document.body.appendChild(area);
    area.select();
    try { document.execCommand('copy'); } catch (e) {}
    area.remove();
  }

  function copyText(text) {
    if (navigator.clipboard && window.isSecureContext) {
      return navigator.clipboard.writeText(text).catch(function () { fallbackCopy(text); });
    }
    fallbackCopy(text);
    return Promise.resolve();
  }

  Array.prototype.slice.call(document.querySelectorAll('.copy-btn[data-copy-target]')).forEach(function (btn) {
    var label = btn.querySelector('span');
    btn.addEventListener('click', function () {
      var target = document.getElementById(btn.dataset.copyTarget);
      if (!target) return;
      copyText(target.textContent).then(function () {
        btn.classList.add('is-copied');
        if (label) label.textContent = 'copied';
        window.setTimeout(function () {
          btn.classList.remove('is-copied');
          if (label) label.textContent = 'copy';
        }, 1600);
      });
    });
  });

  /* ── Boot replay ──────────────────────────────────────────── */

  var replayBtn = document.getElementById('boot-replay');
  var bootLog = document.getElementById('boot-log');

  if (replayBtn && bootLog) {
    var bootLines = Array.prototype.slice.call(bootLog.querySelectorAll('.boot-line'));
    var replaying = false;

    replayBtn.addEventListener('click', function () {
      if (replaying) return;
      replaying = true;
      replayBtn.disabled = true;
      bootLines.forEach(function (line) { line.classList.remove('is-visible'); });
      bootLog.classList.add('is-replaying');

      if (reducedMotion.matches) {
        bootLines.forEach(function (line) { line.classList.add('is-visible'); });
        replaying = false;
        replayBtn.disabled = false;
        return;
      }

      bootLines.forEach(function (line, index) {
        window.setTimeout(function () {
          line.classList.add('is-visible');
          if (index === bootLines.length - 1) {
            window.setTimeout(function () {
              replaying = false;
              replayBtn.disabled = false;
            }, 380);
          }
        }, 210 + index * 240);
      });
    });
  }

  /* ── Simulated YOU Shell ──────────────────────────────────── */

  var shellLog = document.getElementById('shell-log');
  var shellForm = document.getElementById('shell-form');
  var shellInput = document.getElementById('shell-input');

  function addShellLine(text, cls) {
    if (!shellLog) return;
    var line = document.createElement('div');
    line.className = 'line' + (cls ? ' ' + cls : '');
    line.textContent = text;
    shellLog.appendChild(line);
  }

  function addShellPrompt(text) {
    if (!shellLog) return;
    var line = document.createElement('div');
    line.className = 'line prompt-line';
    var prompt = document.createElement('span');
    prompt.className = 'prompt';
    prompt.textContent = 'you@ziqa:~$';
    var command = document.createElement('span');
    command.textContent = text;
    line.appendChild(prompt);
    line.appendChild(document.createTextNode(' '));
    line.appendChild(command);
    shellLog.appendChild(line);
  }

  function shellScroll() {
    if (shellLog) shellLog.scrollTop = shellLog.scrollHeight;
  }

  function shellHelp() {
    addShellLine('commands', 'dim');
    addShellLine('  help              this list');
    addShellLine('  uname -a          kernel and ABI identity');
    addShellLine('  ls /              top-level directories');
    addShellLine('  syscalls          ABI plugin summary');
    addShellLine('  memory            memory layout facts');
    addShellLine('  gui               display paths');
    addShellLine('  neofetch          system summary');
    addShellLine('  ai <question>     local bridge, simulated');
    addShellLine('  clear             clear the session');
  }

  function executeShell(raw) {
    var text = raw.trim();
    if (!text) return;
    addShellPrompt(text);

    if (text === 'clear') {
      shellLog.replaceChildren();
      return;
    }
    if (text === 'help') { shellHelp(); shellScroll(); return; }
    if (text === 'uname -a') {
      addShellLine('ZiqaKernel 1.0 x86_64 ZiqaNative', 'pass');
    } else if (text === 'ls /') {
      addShellLine('bin   dev   etc   home   proc   tmp   you-shell');
    } else if (text === 'cat /proc/version') {
      addShellLine('ZiqaKernel 1.0 / ZiqaNative ABI');
      addShellLine('Linux compatibility: partial, not complete', 'dim');
    } else if (text === 'syscalls') {
      addShellLine('abi plugins  linux · redox · ziqa native', 'pass');
      addShellLine('wasm         feature-gated · runs in ring 0', 'dim');
      addShellLine('linux        180/180 numbers audited against musl', 'dim');
      addShellLine('redox        delegates most numbers to linux; SYS_FMAP special', 'dim');
    } else if (text === 'memory') {
      addShellLine('512 MiB mapped / 4-level paging', 'pass');
      addShellLine('frame allocator  RMM buddy allocator', 'dim');
      addShellLine('kernel heap      0x4444_4444_0000 (inside user half)', 'dim');
      addShellLine('mmap overlap     rejected; isolation still under audit', 'dim');
    } else if (text === 'gui') {
      addShellLine('display   GTK or VNC host runner', 'pass');
      addShellLine('serial    /tmp/ziqa-gui-serial.log', 'dim');
      addShellLine('note      kernel compositor and ZDP are separate paths', 'dim');
    } else if (text === 'neofetch') {
      addShellLine('        ████████        ziqa@qemu', 'dim');
      addShellLine('        ██    ██        os       ZiqaKernel 1.0');
      addShellLine('        ██    ██        arch     x86_64');
      addShellLine('        ██    ██        abi      linux · redox · ziqa native');
      addShellLine('        ████████        shell    you-shell');
      addShellLine('                        display  GTK / VNC host runner', 'dim');
    } else if (text.indexOf('ai ') === 0) {
      addShellLine('[ai] bridge target: Ollama over QEMU user networking', 'dim');
      addShellLine('[ai] output is printed, never executed', 'dim');
      addShellLine('[ai] this demo does not call a model', 'pass');
    } else {
      addShellLine('you-shell: command not found: ' + text, 'dim');
      addShellLine('type help for the command list');
    }
    shellScroll();
  }

  if (shellForm && shellInput) {
    shellForm.addEventListener('submit', function (event) {
      event.preventDefault();
      var value = shellInput.value;
      shellInput.value = '';
      executeShell(value);
      shellInput.focus();
    });

    document.querySelectorAll('.shell-chips button[data-cmd]').forEach(function (chip) {
      chip.addEventListener('click', function () {
        shellInput.value = '';
        executeShell(chip.dataset.cmd || '');
        shellInput.focus();
      });
    });
  }
})();