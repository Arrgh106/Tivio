// Root's page "Integrationen": the closed cards of "Standards für Apps"
// show a summary; it follows the values while editing, built as the server
// builds it ("an · Deutsch · 4 von 15 festgelegt"). The tabs are tabs.js.
// A static file, because the Content-Security-Policy allows no inline
// scripts.
(function () {
  var form = document.getElementById("settings-form");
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
