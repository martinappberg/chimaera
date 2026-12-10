/* chimaera site: theme toggle, mobile nav, and live download links.
   No dependencies; degrades gracefully if the GitHub API is unreachable
   (every button ships with a working /releases/latest fallback href). */
(function () {
  "use strict";

  var REPO = "martinappberg/chimaera";
  var doc = document.documentElement;

  /* ---- Theme -------------------------------------------------------------- */
  function setTheme(t) {
    doc.setAttribute("data-theme", t);
    try {
      localStorage.setItem("chimaera-theme", t);
    } catch (e) {}
  }
  var toggle = document.getElementById("theme-toggle");
  if (toggle) {
    toggle.addEventListener("click", function () {
      setTheme(doc.getAttribute("data-theme") === "dark" ? "light" : "dark");
    });
  }
  // Follow OS changes only while the visitor hasn't made an explicit choice.
  try {
    var mq = matchMedia("(prefers-color-scheme: dark)");
    mq.addEventListener("change", function (e) {
      if (!localStorage.getItem("chimaera-theme"))
        doc.setAttribute("data-theme", e.matches ? "dark" : "light");
    });
  } catch (e) {}

  /* ---- Sticky-nav border on scroll --------------------------------------- */
  var nav = document.getElementById("nav");
  if (nav) {
    var onScroll = function () {
      nav.classList.toggle("scrolled", window.scrollY > 8);
    };
    onScroll();
    window.addEventListener("scroll", onScroll, { passive: true });
  }

  /* ---- Mobile sheet ------------------------------------------------------- */
  var sheet = document.getElementById("sheet");
  var burger = document.getElementById("burger");
  function closeSheet() {
    if (!sheet || !sheet.classList.contains("open")) return;
    if (burger) {
      burger.setAttribute("aria-expanded", "false");
      burger.focus();
    }
    sheet.classList.remove("open");
    sheet.setAttribute("aria-hidden", "true");
    sheet.inert = true;
  }
  if (burger && sheet) {
    burger.addEventListener("click", function () {
      sheet.classList.add("open");
      sheet.inert = false;
      sheet.setAttribute("aria-hidden", "false");
      burger.setAttribute("aria-expanded", "true");
      sheet.querySelector("button[data-close]").focus();
    });
    sheet.addEventListener("click", function (e) {
      if (e.target.closest("[data-close]")) closeSheet();
    });
    document.addEventListener("keydown", function (e) {
      if (e.key === "Escape") closeSheet();
      if (e.key === "Tab" && sheet.classList.contains("open")) {
        var links = sheet.querySelectorAll("a[href], button");
        var first = links[0];
        var last = links[links.length - 1];
        if (e.shiftKey && document.activeElement === first) {
          e.preventDefault();
          last.focus();
        } else if (!e.shiftKey && document.activeElement === last) {
          e.preventDefault();
          first.focus();
        }
      }
    });
  }

  /* ---- Top bar download ---------------------------------------------------- */
  // One download button on screen at a time: the top bar's waits until the
  // hero's has scrolled out of view.
  var heroCta = document.getElementById("hero-dl");
  if (nav && heroCta && "IntersectionObserver" in window) {
    new IntersectionObserver(function (entries) {
      nav.classList.toggle("nav--hero-cta", entries[0].isIntersecting);
    }).observe(heroCta);
  }

  /* ---- Footer year -------------------------------------------------------- */
  var year = document.getElementById("year");
  if (year) year.textContent = String(new Date().getFullYear());

  /* ---- Live downloads from the latest GitHub release ---------------------- */
  // Asset-name suffix match — NOT substring: updater artifacts share the
  // installer's name plus a suffix (chimaera_x.AppImage.sig), and the API's
  // asset order is not guaranteed, so a substring match can hand the hero
  // button a signature file.
  function endsWith(name, suffix) {
    return name.length >= suffix.length && name.indexOf(suffix, name.length - suffix.length) !== -1;
  }
  // Match a release asset by name suffix; returns its browser_download_url.
  function find(assets, needle) {
    for (var i = 0; i < assets.length; i++) {
      if (endsWith(assets[i].name, needle))
        return assets[i].browser_download_url;
    }
    return null;
  }
  function setHref(id, url) {
    var el = document.getElementById(id);
    if (el && url) el.setAttribute("href", url);
  }

  /* ---- Star count, shown in the GitHub button when GitHub answers -------- */
  var starEls = document.querySelectorAll("[data-stars]");
  if (starEls.length) {
    fetch("https://api.github.com/repos/" + REPO, { headers: { Accept: "application/vnd.github+json" } })
      .then(function (r) { if (!r.ok) throw new Error("no repo"); return r.json(); })
      .then(function (repo) {
        var n = repo.stargazers_count;
        if (typeof n !== "number" || n < 1) return;
        var label = n >= 1000 ? (n / 1000).toFixed(1).replace(/\.0$/, "") + "k" : String(n);
        Array.prototype.forEach.call(starEls, function (el) {
          el.textContent = label;
          el.hidden = false;
          // The link has its own name, which would hide the count from a screen reader.
          var link = el.closest("a");
          if (link) link.setAttribute("aria-label", "Chimaera on GitHub, " + label + (n === 1 ? " star" : " stars"));
        });
      })
      .catch(function () {});
  }

  var appList = document.getElementById("asset-list");
  if (!appList) return; // not the landing page

  fetch("https://api.github.com/repos/" + REPO + "/releases/latest", {
    headers: { Accept: "application/vnd.github+json" },
  })
    .then(function (r) {
      if (!r.ok) throw new Error("no release");
      return r.json();
    })
    .then(function (rel) {
      var assets = rel.assets || [];
      var tag = rel.tag_name || "";

      var dmg = find(assets, ".dmg");
      var appimage = find(assets, ".AppImage");
      // Windows NSIS installer. Suffix-match "-setup.exe" so the updater
      // signature "…-setup.exe.sig" (ends in .sig) is never handed out instead.
      var winSetup = find(assets, "-setup.exe");
      var linuxX64 = find(assets, "x86_64-unknown-linux-musl");
      var linuxArm = find(assets, "aarch64-unknown-linux-musl");
      var macDaemon = find(assets, "aarch64-apple-darwin");

      setHref("dl-app", dmg);
      setHref("dl-linux-app", appimage);
      setHref("dl-windows-app", winSetup);
      setHref("dl-linux-x64", linuxX64);
      setHref("dl-linux-arm", linuxArm);
      setHref("dl-macos", macDaemon);

      // Human size for an asset matched by name suffix, e.g. "12.3 MB".
      function sizeOf(needle) {
        for (var i = 0; i < assets.length; i++) {
          if (endsWith(assets[i].name, needle) && assets[i].size)
            return (assets[i].size / 1048576).toFixed(1) + " MB";
        }
        return null;
      }

      // The primary button follows the visitor's OS; macOS is the shipped
      // default so an unknown/blocked UA still gets a working button. The
      // shipped default icon is the Apple mark — swap it for Linux/Windows or
      // those visitors get the wrong logo above the right label.
      var ua = navigator.userAgent || "";
      var isWindows = ua.indexOf("Windows") !== -1;
      var isLinux =
        !isWindows && ua.indexOf("Linux") !== -1 && ua.indexOf("Android") === -1;
      var label = document.getElementById("dl-app-label");
      var note = document.getElementById("dl-app-note");
      var icon = document.getElementById("dl-app-icon");
      function strokeIcon(pathD) {
        if (!icon) return;
        icon.setAttribute("fill", "none");
        icon.setAttribute("stroke", "currentColor");
        icon.setAttribute("stroke-width", "1.8");
        icon.setAttribute("stroke-linecap", "round");
        icon.setAttribute("stroke-linejoin", "round");
        icon.innerHTML = pathD;
      }
      if (isWindows && winSetup) {
        setHref("dl-app", winSetup);
        if (label) label.textContent = "Download for Windows";
        if (icon) {
          icon.setAttribute("fill", "currentColor");
          icon.setAttribute("stroke", "none");
          icon.innerHTML =
            '<path d="M3 5.6l7.2-1v7.1H3zM11 4.5l10-1.4v8.6H11zM3 12.7h7.2v6.9L3 18.6zM11 12.7h10v8.6l-10-1.4z"/>';
        }
        if (note) {
          var wsz = sizeOf("-setup.exe");
          // Honest label: the Windows engine runs in WSL2 and is beta.
          note.textContent =
            "x64 · installer" + (wsz ? " · " + wsz : "") + " · beta (runs in WSL2)";
        }
      } else if (isLinux && appimage) {
        setHref("dl-app", appimage);
        if (label) label.textContent = "Download for Linux";
        strokeIcon('<path d="M5 16l6-6-6-6M12 18h7"/>');
        if (note) {
          var lsz = sizeOf(".AppImage");
          note.textContent =
            "x86_64 · AppImage" + (lsz ? " · " + lsz : "") +
            " · signed updates (.deb/.rpm on GitHub)";
        }
      } else if (dmg && note) {
        var msz = sizeOf(".dmg");
        note.textContent =
          "Apple Silicon · .dmg" + (msz ? " · " + msz : "") + " · signed updates";
      }

      if (tag) {
        var relEl = document.getElementById("release-tag");
        if (relEl) relEl.textContent = tag + " · native app";
      }

      // The hero's button downloads directly only for a system this page
      // recognised. Anything else (a phone, a tablet, ChromeOS, a Windows or
      // Linux visitor when that build is missing) keeps the link to the
      // download section. iPadOS reports itself as a Mac, so touch rules it out.
      var isMac =
        /Macintosh|Mac OS X/.test(ua) && !/iPhone|iPad|iPod/.test(ua) &&
        !(navigator.maxTouchPoints > 1);
      var known =
        (isWindows && winSetup) || (isLinux && appimage) || (isMac && dmg);
      var heroDl = document.getElementById("hero-dl");
      var mainDl = document.getElementById("dl-app");
      if (heroDl && mainDl && known && /^https:/.test(mainDl.getAttribute("href") || "")) {
        heroDl.setAttribute("href", mainDl.getAttribute("href"));
        var heroLabel = document.getElementById("hero-dl-label");
        if (heroLabel && label) heroLabel.textContent = label.textContent;
        var heroNote = document.getElementById("hero-dl-note");
        // The Mac build is Apple Silicon only, and a Mac cannot be told apart
        // from its user agent, so the note says which build this is.
        if (heroNote && tag)
          heroNote.textContent =
            "Free and open source · " + tag + (isMac ? " · Apple Silicon" : "");
      }
    })
    .catch(function () {
      /* Keep the shipped fallbacks (→ /releases/latest). Nothing to do. */
    });
})();
