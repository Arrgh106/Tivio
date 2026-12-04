// Root's page "Integrationen": the three parts as tabs ("Zugänge",
// "Standards für Apps", "Abweichungen"). Without this script the tabs are
// anchors and the parts are shown one below the other.
// The active tab is in the address (#zugaenge, #standards, #abweichungen).
// The settings form is sent to the page's address with that hash; the
// answer (a redirect, or the refused form) keeps it, so the same tab is
// shown after saving. Saving sends both tabs of the form at once. After a
// refused save the tab with the first message is shown.
// The closed cards of "Standards für Apps" show a summary; it follows the
// values while editing, built as the server builds it ("an · Deutsch · 4
// von 15 festgelegt"). A static file, because the Content-Security-Policy
// allows no inline scripts.
(function () {
  var nav = document.querySelector("[data-int-tabs]");
  if (!nav) return;
  var page = nav.closest("[data-settings-page]") || document.body;
  var form = document.getElementById("settings-form");
  var base = form ? form.getAttribute("action").split("#")[0] : "";
  var tabs = Array.prototype.slice.call(nav.querySelectorAll("[data-int-tab]"));
  var ids = tabs.map(function (tab) {
    return tab.getAttribute("data-int-tab");
  });
  var save = document.querySelector("[data-int-form-save]");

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
    if (form) {
      form.setAttribute("action", base + "#" + id);
      // The form's own button only next to its fields.
      if (save) save.hidden = !form.contains(panel(id));
    }
  }

  function select(id, focus) {
    show(id, focus);
    if (window.history && history.replaceState) history.replaceState(null, "", "#" + id);
  }

  function fromHash() {
    var id = window.location.hash.slice(1);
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
  var error = document.querySelector("[data-int-panel] .setting-error");
  if (error && !(first && panel(first).querySelector(".setting-error"))) {
    first = error.closest("[data-int-panel]").id;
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

  // ---- Summaries of the cards ----
  var texts = document.querySelector("[data-int-summary-texts]");

  function summary(card) {
    var rows = card.querySelectorAll("[data-setting]");
    var set = 0;
    var parts = [];
    for (var i = 0; i < rows.length; i++) {
      var radios = rows[i].querySelectorAll('input[type="radio"]');
      var choice = rows[i].querySelector("select");
      var value = "-";
      var label = null;
      if (radios.length) {
        for (var j = 0; j < radios.length; j++) {
          if (radios[j].checked) value = radios[j].value;
        }
        // The main switch: the card's first setting.
        if (i === 0 && value !== "-") {
          if (value === "true") label = texts.getAttribute("data-on");
          else if (value === "") label = texts.getAttribute("data-off");
          else label = value;
        }
      } else if (choice) {
        value = choice.value;
        if (value !== "-" && choice.selectedIndex >= 0) label = choice.options[choice.selectedIndex].text;
      }
      if (value === "-") continue;
      set++;
      if (label !== null) parts.push(label);
    }
    if (!set) return texts.getAttribute("data-none");
    if (rows.length > 1) {
      parts.push(texts.getAttribute("data-count").replace("{n}", set).replace("{total}", rows.length));
    }
    return parts.join(" · ");
  }

  function summarize() {
    if (!texts) return;
    var cards = document.querySelectorAll("[data-int-card]");
    for (var i = 0; i < cards.length; i++) {
      var out = cards[i].querySelector("[data-int-summary]");
      if (out) out.textContent = summary(cards[i]);
    }
  }

  document.addEventListener("change", function (event) {
    if (event.target.closest && event.target.closest("[data-int-card]")) summarize();
  });
  // "reset" fires before the fields are reset.
  document.addEventListener("reset", function (event) {
    if (event.target === form) setTimeout(summarize, 0);
  });
  // Back/forward cache: the form may come back with changed values.
  window.addEventListener("pageshow", summarize);
})();
