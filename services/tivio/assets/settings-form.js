// TV and mobile settings: counts the fields that differ from the values the
// page was loaded with and shows the count in a badge next to the header
// buttons and in a bar at the bottom ("Zurücksetzen", "Änderungen
// speichern"). Without this script the page works as before. The loaded
// values are the HTML defaults (defaultValue, defaultChecked,
// defaultSelected), which is also what form.reset() restores.
// After a refused save the form shows the submitted values as its defaults;
// data-unsaved-initial then counts as (at least) one change until the page
// is saved or reloaded. While changes are unsaved, the live search does not
// replace the form (a hint says so; it runs after a reset), and leaving the
// page asks first. A static file, because the Content-Security-Policy allows
// no inline scripts.
(function () {
  var dirty = 0;
  var submitting = false;
  var blocked = false;
  // The query the results on the page belong to.
  var shownQuery = null;

  function searchInput() {
    return document.getElementById("settings-q");
  }

  function changed(el) {
    if (el.type === "hidden" || el.type === "submit" || el.type === "button") return false;
    if (el.type === "checkbox" || el.type === "radio") return el.checked !== el.defaultChecked;
    if (el.tagName === "SELECT") {
      for (var i = 0; i < el.options.length; i++) {
        if (el.options[i].selected !== el.options[i].defaultSelected) return true;
      }
      return false;
    }
    return el.value !== el.defaultValue;
  }

  // One change per setting row, however many inputs it has.
  function count(form) {
    var n = 0;
    var rows = form.querySelectorAll(".setting-row");
    for (var r = 0; r < rows.length; r++) {
      var inputs = rows[r].querySelectorAll("input, select, textarea");
      for (var i = 0; i < inputs.length; i++) {
        if (changed(inputs[i])) {
          n++;
          break;
        }
      }
    }
    if (form.hasAttribute("data-unsaved-initial")) n = Math.max(n, 1);
    return n;
  }

  function text(el, n) {
    return n === 1 ? el.getAttribute("data-one") : el.getAttribute("data-many").replace("{n}", n);
  }

  function update() {
    var form = document.getElementById("settings-form");
    dirty = form ? count(form) : 0;
    var badge = document.querySelector("[data-unsaved-badge]");
    var bar = document.querySelector("[data-unsaved-bar]");
    if (badge) {
      badge.hidden = dirty === 0;
      if (dirty) badge.textContent = text(badge, dirty);
    }
    var hint = document.querySelector("[data-search-blocked]");
    if (!dirty && blocked) {
      blocked = false;
      var input = searchInput();
      var search = document.querySelector("[data-settings-search]");
      if (input && search && window.htmx && input.value !== shownQuery) {
        window.htmx.trigger(search, "submit");
      }
    }
    if (hint) hint.hidden = !blocked;
    if (bar) {
      bar.hidden = dirty === 0;
      if (dirty) {
        bar.querySelector("[data-unsaved-count]").textContent = dirty;
        var sub = bar.querySelector("[data-unsaved-text]");
        sub.textContent = text(sub, dirty);
      }
    }
  }

  document.addEventListener("input", function (event) {
    if (event.target.closest && event.target.closest("#settings-form")) update();
  });
  document.addEventListener("change", function (event) {
    if (event.target.closest && event.target.closest("#settings-form")) update();
  });
  // "reset" fires before the fields are reset.
  document.addEventListener("reset", function (event) {
    if (event.target.id === "settings-form") setTimeout(update, 0);
  });
  document.addEventListener("click", function (event) {
    if (!event.target.closest) return;
    // "Verwerfen" after a refused save: leaving is what the user asked for.
    if (event.target.closest("[data-unsaved-discard]")) submitting = true;
    if (!event.target.closest("[data-unsaved-reset]")) return;
    var reload = event.target.closest("[data-unsaved-reset]").getAttribute("data-reload");
    if (reload) {
      // After a refused save the defaults are the refused values: go back to
      // the stored ones, like "Verwerfen".
      submitting = true;
      window.location.href = reload;
      return;
    }
    var form = document.getElementById("settings-form");
    if (form) form.reset();
  });
  document.addEventListener("submit", function (event) {
    if (event.target.id === "settings-form") submitting = true;
  });
  // The live search would replace the form and drop the changes.
  document.addEventListener("htmx:confirm", function (event) {
    if (!event.target.matches || !event.target.matches("[data-settings-search]")) return;
    if (dirty) {
      event.preventDefault();
      blocked = true;
      update();
      return;
    }
    var input = searchInput();
    if (input) shownQuery = input.value;
  });
  document.addEventListener("htmx:afterSettle", update);
  window.addEventListener("beforeunload", function (event) {
    if (!dirty || submitting) return;
    event.preventDefault();
    event.returnValue = "";
  });
  // Back/forward cache: the form may come back with changed values.
  window.addEventListener("pageshow", function () {
    submitting = false;
    update();
  });

  function start() {
    var input = searchInput();
    if (input) shownQuery = input.defaultValue;
    update();
  }
  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", start);
  else start();
})();
