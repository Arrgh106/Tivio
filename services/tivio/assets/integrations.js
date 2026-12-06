// Root's page "Integrationen": the closed cards of "Einstellungen"
// show a summary; it follows the values while editing, built as the server
// builds it: the main switch (the card's first setting) and, while it is
// on, the chosen language ("an · Deutsch", "aus") or the chosen languages
// of a tick list (at most three names, then "+N"). The tabs are tabs.js.
// A static file, because the Content-Security-Policy allows no inline
// scripts.
(function () {
  var form = document.getElementById("settings-form");
  var texts = document.querySelector("[data-int-summary-texts]");

  function summary(card) {
    var rows = card.querySelectorAll("[data-setting]");
    var parts = [];
    for (var i = 0; i < rows.length; i++) {
      var toggle = rows[i].querySelector('input[type="checkbox"]');
      var choice = rows[i].querySelector("select");
      var ticks = rows[i].querySelectorAll("input.tile-input");
      if (ticks.length) {
        var names = [];
        for (var j = 0; j < ticks.length; j++) {
          if (ticks[j].checked) names.push(ticks[j].parentNode.textContent.trim());
        }
        if (names.length) {
          var text = names.slice(0, 3).join(", ");
          if (names.length > 3) text += " +" + (names.length - 3);
          parts.push(text);
        }
      } else if (i === 0 && toggle) {
        if (!toggle.checked) return texts.getAttribute("data-off");
        parts.push(texts.getAttribute("data-on"));
      } else if (choice && choice.selectedIndex >= 0) {
        parts.push(choice.options[choice.selectedIndex].text);
      }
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
