/* chimaera site: the hero's scripted workspace.
   One ask per highlighted word in the sentence above it: the message types
   and sends, the agent answers in the chat, and the pane beside it changes
   while the agent works. A tab or a word jumps to its ask.
   Hovering the window holds it on a finished ask. With reduced motion each
   ask is shown finished, without typing. No dependencies. */
(function () {
  "use strict";

  var box = document.getElementById("hero-ask");
  var chips = document.getElementById("hero-ask-chips");
  var text = document.getElementById("hero-ask-text");
  var then = document.getElementById("hero-ask-then");
  var log = document.getElementById("ask-log");
  var win = document.getElementById("ask-win");
  if (!box || !chips || !text || !then || !log || !win) return;

  // chips: what was selected. ask: the words typed.
  // work: the agent's activity row. reply: its answer. then: the caption.
  var asks = [
    { verb: "run", scene: "term", chips: [],
      ask: "Fit the drought model on the cluster.",
      work: "Ran sbatch fit_model.sh", reply: "Job 48211 finished in four minutes. The fit is in results.csv, with a figure.",
      then: "Your agents run in terminals you can watch, and what they produce lands in the project." },
    { verb: "context", scene: "context", chips: [],
      ask: "Who has the yield figure?",
      work: "Message to Codex", reply: "Codex is redrawing it in figures/yield.png. I asked it to tell us when it is done.",
      then: "Your agents see who is working on what in the workspace, and they message each other." },
    { verb: "point", scene: "figure", chips: ["yield.png · area"],
      ask: "Put this panel on a log scale.",
      work: "Ran plot_yield.py", reply: "Updated plot_yield.py and redrew panel B on a log scale.",
      then: "Draw a box on any figure or PDF page to send that region to your agent." },
    { verb: "extend", scene: "genome", chips: ["chr3H:412.1-412.3 Mb"],
      ask: "What sits under this peak?",
      work: "Read variants.vcf", reply: "HvDRO1, with four variants. Two fall in its first exon.",
      then: "An extension adds a view for you and tools for your agents on the same files." },
    { verb: "anywhere", scene: "nb", chips: [],
      ask: "Open the notebook running on the cluster.",
      work: "Opened cn-114:8888", reply: "JupyterLab from the compute node of job 48305 is open beside the chat.",
      then: "The workspace runs on your computer, an SSH server, or inside a Slurm job, and a notebook running there opens as a pane." }
  ];


  var scenes = {};
  Array.prototype.forEach.call(win.querySelectorAll(".ask-scene"), function (el) {
    scenes[el.getAttribute("data-scene")] = el;
  });
  var tabs = Array.prototype.slice.call(win.querySelectorAll(".ask-pane__tabs button"));
  // The other agents in the rail: the one a message goes to works for a moment.
  var peers = {};
  Array.prototype.forEach.call(win.querySelectorAll(".ask-rail__row[data-agent]"), function (el) {
    peers[el.getAttribute("data-agent")] = el;
  });
  function peerOf(a) {
    var m = /^Message to (\w+)/.exec(a.work);
    return m ? peers[m[1]] : null;
  }
  // The words in the sentence above the window: the one being shown is
  // pressed, and pressing one jumps to its ask.
  var verbs = Array.prototype.slice.call(document.querySelectorAll(".hero__lead--verbs [data-verb]"));
  function markVerb(index) {
    verbs.forEach(function (v) {
      v.setAttribute("aria-pressed", v.getAttribute("data-verb") === asks[index].verb ? "true" : "false");
    });
  }
  var CHECK = '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M3.5 8.5l3 3 6-7"/></svg>';
  var SPIN = '<svg viewBox="0 0 16 16" aria-hidden="true"><path d="M8 2.5a5.5 5.5 0 1 0 5.5 5.5"/></svg>';

  var calm = false;
  try {
    calm = matchMedia("(prefers-reduced-motion: reduce)").matches;
  } catch (e) {}

  var i = 0;
  var run = 0; // bumps on every jump, so a superseded chain stops itself
  var paused = false;
  win.addEventListener("pointerenter", function () { paused = true; });
  win.addEventListener("pointerleave", function () { paused = false; });

  function later(ms, fn, hold) {
    var mine = run;
    setTimeout(function tick() {
      if (mine !== run) return;
      if (hold && paused) return void setTimeout(tick, 200);
      fn();
    }, ms);
  }

  function esc(s) {
    return s.replace(/&/g, "&amp;").replace(/</g, "&lt;");
  }
  function chipHtml(a) {
    return a.chips.map(function (c) { return '<span class="ask-chip">' + esc(c) + "</span>"; }).join("");
  }

  function showScene(a, fresh) {
    Object.keys(scenes).forEach(function (name) {
      var el = scenes[name];
      if (name === a.scene) return;
      el.classList.remove("is-shown", "is-on", "is-working", "is-done");
      el.hidden = true;
    });
    var el = scenes[a.scene];
    if (fresh) el.classList.remove("is-working", "is-done");
    el.hidden = false;
    void el.offsetWidth; // let the fade start from 0
    el.classList.add("is-shown");
    tabs.forEach(function (t) {
      var on = t.getAttribute("data-scene") === a.scene;
      t.setAttribute("aria-pressed", on ? "true" : "false");
      // Keep the active tab in view inside its strip (never scrolls the page).
      if (on && t.parentNode) {
        var strip = t.parentNode;
        var end = t.offsetLeft + t.offsetWidth;
        if (end > strip.scrollLeft + strip.clientWidth) strip.scrollLeft = end - strip.clientWidth;
        else if (t.offsetLeft < strip.scrollLeft) strip.scrollLeft = t.offsetLeft;
      }
    });
    Object.keys(peers).forEach(function (k) { peers[k].classList.remove("is-busy"); });
  }

  function caption(s) {
    then.classList.add("is-out");
    later(calm ? 0 : 260, function () {
      then.textContent = s;
      then.classList.remove("is-out");
    });
  }

  function add(cls, html) {
    var el = document.createElement("div");
    el.className = "ask-msg " + cls;
    el.innerHTML = html;
    log.appendChild(el);
    // One conversation: older turns leave from the top.
    while (log.children.length > 9) log.removeChild(log.firstChild);
    return el;
  }

  // A jump can land in the middle of an ask: the row that was still working
  // would spin for good, and the composer would stay in its sending state.
  function settle() {
    box.classList.remove("is-sending");
    Array.prototype.forEach.call(log.querySelectorAll(".is-running"), function (row) {
      log.removeChild(row);
    });
  }

  function composer(empty) {
    box.setAttribute("data-empty", empty ? "true" : "false");
  }

  function send(a) {
    box.classList.add("is-sending");
    later(160, function () {
      box.classList.remove("is-sending");
      add("ask-msg--you", chipHtml(a) + "<span>" + esc(a.ask) + "</span>");
      chips.textContent = "";
      text.textContent = "";
      composer(true);
      box.setAttribute("data-typing", "false");
      later(520, function () {
        var row = add("ask-msg--work is-running", SPIN + "<span>" + esc(a.work) + "</span>");
        scenes[a.scene].classList.add("is-working");
        var peer = peerOf(a);
        if (peer) peer.classList.add("is-busy");
        later(peer ? 1700 : 1300, function () {
          if (peer) peer.classList.remove("is-busy");
          row.classList.remove("is-running");
          row.innerHTML = CHECK + "<span>" + esc(a.work) + "</span>";
          scenes[a.scene].classList.add("is-done");
          later(380, function () {
            add("ask-msg--reply", esc(a.reply));
            later(3400, function () { play((i + 1) % asks.length); }, true);
          });
        });
      });
    });
  }

  function type(a, n) {
    text.innerHTML = esc(a.ask.slice(0, n));
    if (n < a.ask.length) later(24 + Math.random() * 30, function () { type(a, n + 1); });
    else later(520, function () { send(a); });
  }

  // One ask, start to finish: the file, the selection, the chip, the words,
  // the answer, the change.
  function play(index) {
    i = index;
    markVerb(i);
    var a = asks[i];
    var el = scenes[a.scene];
    var same = !el.hidden && el.classList.contains("is-on");
    caption(a.then);
    later(260, function () {
      chips.textContent = "";
      text.textContent = "";
      composer(true);
      showScene(a, !same);
      later(same ? 300 : 620, function () {
        el.classList.add("is-on");
        later(same ? 200 : 620, function () {
          chips.innerHTML = chipHtml(a);
          composer(false);
          box.setAttribute("data-typing", "true");
          later(380, function () { type(a, 1); });
        });
      });
    });
  }

  // The finished state of one ask, with no motion.
  function show(index) {
    i = index;
    markVerb(i);
    var a = asks[i];
    showScene(a, true);
    scenes[a.scene].classList.add("is-on", "is-working", "is-done");
    log.textContent = "";
    add("ask-msg--you", chipHtml(a) + "<span>" + esc(a.ask) + "</span>");
    add("ask-msg--work", CHECK + "<span>" + esc(a.work) + "</span>");
    add("ask-msg--reply", esc(a.reply));
    chips.textContent = "";
    text.textContent = "";
    composer(true);
    then.textContent = a.then;
  }
  function slideshow() {
    later(7000, function () { show((i + 1) % asks.length); slideshow(); }, true);
  }

  tabs.forEach(function (t) {
    t.addEventListener("click", function () {
      var scene = t.getAttribute("data-scene");
      for (var k = 0; k < asks.length; k++) {
        if (asks[k].scene !== scene) continue;
        run++;
        settle();
        if (calm) { show(k); slideshow(); } else play(k);
        return;
      }
    });
  });

  verbs.forEach(function (v) {
    v.addEventListener("click", function () {
      for (var k = 0; k < asks.length; k++) {
        if (asks[k].verb !== v.getAttribute("data-verb")) continue;
        run++;
        settle();
        if (calm) { show(k); slideshow(); } else play(k);
        return;
      }
    });
  });
  markVerb(0);

  // The page ships with the first ask written in the composer, so it reads
  // without JS; with JS that ask plays from the top.
  if (calm) { show(0); slideshow(); }
  else {
    then.textContent = asks[0].then;
    scenes[asks[0].scene].classList.remove("is-working", "is-done");
    composer(false);
    later(350, function () { type(asks[0], asks[0].ask.length); });
  }
})();
