// Pages with tabs (Root's "Integrationen" and "Anfragen"): the parts of the
// page ([data-tab-panel]) as tabs ([data-tabs] with links [data-tab]).
// Without this script the tabs are anchors and the parts are shown one
// below the other, each with its heading.
// The active tab is in the address (#<id of the part>). The settings form
// (#settings-form, if any) is sent to the page's address with that hash;
// the answer (a redirect, or the refused form) keeps it, so the same tab is
// shown after saving (through the bar of unsaved changes, settings-form.js).
// After a refused save the tab with the first message is shown.
// A static file, because the Content-Security-Policy allows no inline
// scripts.
(function () {
  var nav = document.querySelector("[data-tabs]");
  if (!nav) return;
  var page = nav.closest("[data-settings-page]") || document.body;
  var form = document.getElementById("settings-form");
  var base = form ? form.getAttribute("action").split("#")[0] : "";
  var tabs = Array.prototype.slice.call(nav.querySelectorAll("[data-tab]"));
  var ids = tabs.map(function (tab) {
    return tab.getAttribute("data-tab");
  });
  // A tab's former name (data-tab-alias): an old link (#<alias>) still
  // opens it.
  var aliases = {};
  tabs.forEach(function (tab) {
    var alias = tab.getAttribute("data-tab-alias");
    if (alias) aliases[alias] = tab.getAttribute("data-tab");
  });

  function panel(id) {
    return document.getElementById(id);
  }

  function show(id, focus) {
    for (var i = 0; i < tabs.length; i++) {
      var on = ids[i] === id;
      tabs[i].setAttribute("aria-selected", on ? "true" : "false");
      tabs[i].tabIndex = on ? 0 : -1;
      tabs[i].classList.toggle("settings-tab-active", on);
      panel(ids[i]).hidden = !on;
      if (on && focus) tabs[i].focus();
      // On phones the strip scrolls: keep the active tab in sight.
      if (on) {
        var strip = nav.getBoundingClientRect();
        var box = tabs[i].getBoundingClientRect();
        if (box.right > strip.right) nav.scrollLeft += box.right - strip.right;
        else if (box.left < strip.left) nav.scrollLeft -= strip.left - box.left;
      }
    }
    if (form) form.setAttribute("action", base + "#" + id);
  }

  function select(id, focus) {
    show(id, focus);
    if (window.history && history.replaceState) history.replaceState(null, "", "#" + id);
  }

  function fromHash() {
    var id = window.location.hash.slice(1);
    if (Object.prototype.hasOwnProperty.call(aliases, id)) id = aliases[id];
    return ids.indexOf(id) >= 0 ? id : null;
  }

  nav.setAttribute("role", "tablist");
  tabs.forEach(function (tab, i) {
    var target = panel(ids[i]);
    tab.setAttribute("role", "tab");
    tab.id = "tab-" + ids[i];
    tab.setAttribute("aria-controls", ids[i]);
    target.setAttribute("role", "tabpanel");
    target.setAttribute("aria-labelledby", tab.id);
    tab.addEventListener("click", function (event) {
      event.preventDefault();
      select(ids[i], false);
    });
    tab.addEventListener("keydown", function (event) {
      var next = { ArrowRight: i + 1, ArrowLeft: i - 1, Home: 0, End: tabs.length - 1 }[event.key];
      if (next === undefined) return;
      event.preventDefault();
      select(ids[(next + tabs.length) % tabs.length], true);
    });
  });
  page.classList.add("is-tabbed");

  var first = fromHash();
  var error = document.querySelector("[data-tab-panel] .setting-error");
  if (error && !(first && panel(first).querySelector(".setting-error"))) {
    first = error.closest("[data-tab-panel]").id;
  }
  show(first || ids[0], false);
  if (fromHash()) {
    // The hash names a tab, not a place to scroll to: the messages after
    // saving are at the top.
    window.scrollTo(0, 0);
    window.addEventListener("load", function () {
      window.scrollTo(0, 0);
    });
  }
  window.addEventListener("hashchange", function () {
    var id = fromHash();
    if (id) show(id, false);
  });
})();
