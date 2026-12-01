// TV and mobile settings: counts the fields that differ from the values the
// page was loaded with and shows the count in a badge next to the header
// buttons and in a bar at the bottom ("Zurücksetzen", "Änderungen
// speichern"). Without this script the page works as before. The loaded
// values are the HTML defaults (defaultValue, defaultChecked,
// defaultSelected), which is also what form.reset() restores.
// While changes are unsaved, the live search does not replace the form and
// leaving the page asks first. A static file, because the
// Content-Security-Policy allows no inline scripts.
(function () {
  var dirty = 0;
  var submitting = false;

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
    if (!event.target.closest || !event.target.closest("[data-unsaved-reset]")) return;
    var form = document.getElementById("settings-form");
    if (form) form.reset();
  });
  document.addEventListener("submit", function (event) {
    if (event.target.id === "settings-form") submitting = true;
  });
  // The live search would replace the form and drop the changes.
  document.addEventListener("htmx:confirm", function (event) {
    if (dirty && event.target.matches && event.target.matches("[data-settings-search]")) {
      event.preventDefault();
    }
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

  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", update);
  else update();
})();
