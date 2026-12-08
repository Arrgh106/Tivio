// Root's collections (Startseite → Sammlungen): the tile of each folder.
// The way to the picture ([data-tile-mode]: logo, own address, none) shows
// its part ([data-mode-part]) only. The logo grid ([data-logo-grid]) is
// searched as one types ([data-logo-q], 300 ms after the last key; Enter and
// the search button search at once) through Root's JSON route
// (data-logos-path on the form); the chosen logo stays in the grid. Picking
// a logo suggests the brand's color (data-color) when the color field is
// empty or still holds the last suggestion (data-suggested): a color typed
// by hand is never replaced. The color field ([data-tile-color]) gets a
// color picker and a "no color" button (both hidden without this script).
// The preview ([data-tile-preview]) follows the fields: with a logo the
// picture Tivio makes (the saved one, data-saved-src, while logo, color and
// shape are the saved ones; else Root's preview route, data-preview-path);
// with an address of one's own the picture as the apps show it (centred
// and fitted, or edge to edge when it has the tile's aspect ratio: 16:9
// landscape, 2:3 portrait); else the title. Changed fields get an input
// event, so the bar of unsaved changes (settings-form.js) counts them.
// Without this script all parts show, the search button searches by
// reloading the page and the page shows the saved tile.
// A static file, because the Content-Security-Policy allows no inline
// scripts.
(function () {
  // How far a picture's aspect ratio may be off and still count as the tile's.
  var TOLERANCE = 0.03;
  var DEBOUNCE = 300;
  var HEX = /^#?[0-9a-fA-F]{6}$/;
  var form = document.getElementById("settings-form");
  var logosPath = form ? form.getAttribute("data-logos-path") : null;
  var previewPath = form ? form.getAttribute("data-preview-path") : null;
  var headingTemplate = form ? form.getAttribute("data-logo-heading-template") || "" : "";

  function color(text) {
    text = text.trim();
    if (!HEX.test(text)) return null;
    return "#" + text.replace("#", "").toUpperCase();
  }

  function cover(text) {
    text = text.trim();
    if (!/^https:\/\/[^\s]+$/.test(text)) return null;
    try {
      var url = new URL(text);
      // As the server checks it: a host right after "https://", no user
      // or password.
      var rest = text.slice("https://".length);
      if (rest.charAt(0) === "/" || rest.charAt(0) === String.fromCharCode(92)) return null;
      return url.protocol === "https:" && url.hostname && !url.username && !url.password
        ? text
        : null;
    } catch (e) {
      return null;
    }
  }

  function changed(input) {
    input.dispatchEvent(new Event("input", { bubbles: true }));
    input.dispatchEvent(new Event("change", { bubbles: true }));
  }

  // One choice of the grid, as the server renders it.
  function choice(name, logo) {
    var label = document.createElement("label");
    label.className = "ccoll-logo-choice";
    label.title = logo.name;
    label.setAttribute("data-logo-choice", "");
    var input = document.createElement("input");
    input.type = "radio";
    input.className = "sr-only";
    input.name = name;
    input.value = logo.url;
    input.setAttribute("data-color", logo.color || "");
    var thumb = document.createElement("span");
    thumb.className = "ccoll-logo-thumb";
    var img = document.createElement("img");
    img.src = logo.thumb || logo.url;
    img.alt = "";
    img.loading = "lazy";
    img.referrerPolicy = "no-referrer";
    thumb.appendChild(img);
    var title = document.createElement("span");
    title.className = "ccoll-logo-name";
    title.textContent = logo.name;
    var origin = document.createElement("span");
    origin.className = "ccoll-logo-origin";
    origin.textContent = logo.origin + (logo.country ? " · " + logo.country : "");
    label.appendChild(input);
    label.appendChild(thumb);
    label.appendChild(title);
    label.appendChild(origin);
    return label;
  }

  function setUp(box) {
    var q = function (sel) {
      return box.querySelector(sel);
    };
    var preview = q("[data-tile-preview]");
    if (!preview) return;
    var title = q("[data-tile-title-input]");
    var coverInput = q("[data-tile-cover]");
    var shape = q("[data-tile-shape]");
    var colorInput = q("[data-tile-color]");
    var picker = q("[data-tile-picker]");
    var none = q("[data-tile-nocolor]");
    var modes = box.querySelectorAll("[data-tile-mode]");
    var grid = q("[data-logo-grid]");
    var search = q("[data-logo-q]");
    var searchButton = q("[data-logo-search]");
    var heading = q("[data-logo-heading]");
    var empty = q("[data-logo-empty]");
    var unavailable = q("[data-logos-unavailable]");
    var fill = preview.querySelector("[data-tile-fill]");
    var img = preview.querySelector("[data-tile-img]");
    var label = preview.querySelector("[data-tile-title]");
    var savedSrc = preview.getAttribute("data-saved-src") || "";
    var savedKey = preview.getAttribute("data-saved-key") || "";

    function mode() {
      for (var i = 0; i < modes.length; i++) {
        if (modes[i].checked) return modes[i].value;
      }
      return "logo";
    }

    function chosenLogo() {
      if (!grid) return null;
      var checked = grid.querySelector("input[type=radio]:checked");
      return checked ? checked.value : null;
    }

    function fit() {
      var landscape = shape && shape.value === "LANDSCAPE";
      var want = landscape ? 16 / 9 : 2 / 3;
      var full = false;
      if (img.naturalWidth && img.naturalHeight) {
        var ratio = img.naturalWidth / img.naturalHeight;
        full = Math.abs(ratio / want - 1) <= TOLERANCE;
      }
      preview.classList.toggle("is-full", full);
    }

    function show(src) {
      if (src) {
        if (img.getAttribute("src") !== src) {
          preview.classList.remove("is-full");
          img.setAttribute("src", src);
        }
        img.hidden = false;
        label.hidden = true;
      } else {
        img.hidden = true;
        img.removeAttribute("src");
        label.hidden = false;
      }
    }

    function update() {
      var landscape = shape && shape.value === "LANDSCAPE";
      var shapeValue = landscape ? "LANDSCAPE" : "POSTER";
      preview.classList.toggle("ccoll-tile-landscape", landscape);
      preview.classList.toggle("ccoll-tile-poster", !landscape);
      var c = colorInput ? color(colorInput.value) : null;
      fill.setAttribute("fill", c || "none");
      if (picker && c) picker.value = c.toLowerCase();
      var m = mode();
      var parts = box.querySelectorAll("[data-mode-part]");
      for (var i = 0; i < parts.length; i++) {
        parts[i].hidden = parts[i].getAttribute("data-mode-part") !== m;
      }
      var src = null;
      if (m === "logo") {
        var logo = chosenLogo();
        if (logo && previewPath) {
          var key = logo + "|" + (c || "") + "|" + shapeValue;
          src =
            key === savedKey && savedSrc
              ? savedSrc
              : previewPath +
                "?logo=" + encodeURIComponent(logo) +
                "&color=" + encodeURIComponent(c || "") +
                "&shape=" + shapeValue;
        }
      } else if (m === "url") {
        src = coverInput ? cover(coverInput.value) : null;
      }
      show(src);
      if (title) label.textContent = title.value;
      fit();
    }

    // The brand's color, unless the field holds a color of one's own.
    function suggest(input) {
      if (!colorInput) return;
      var suggestion = input.getAttribute("data-color") || "";
      var last = colorInput.getAttribute("data-suggested") || "";
      var current = colorInput.value.trim().toUpperCase();
      if (current === "" || (last && current === last.toUpperCase())) {
        if (colorInput.value !== suggestion) {
          colorInput.value = suggestion;
          changed(colorInput);
        }
        colorInput.setAttribute("data-suggested", suggestion);
      }
    }

    function fillGrid(logos, failed) {
      var name = grid.getAttribute("data-name");
      var chosen = chosenLogo();
      var items = grid.querySelectorAll("[data-logo-choice]");
      for (var i = 0; i < items.length; i++) {
        var input = items[i].querySelector("input");
        // The chosen logo stays (first), so searching never loses the choice.
        if (!input || input.value !== chosen) grid.removeChild(items[i]);
      }
      for (var j = 0; j < logos.length; j++) {
        if (logos[j].url !== chosen) grid.appendChild(choice(name, logos[j]));
      }
      if (unavailable) unavailable.hidden = !failed;
      if (empty) empty.hidden = failed || grid.querySelector("[data-logo-choice]") !== null;
    }

    var timer = null;
    var asked = 0;
    function runSearch() {
      if (!grid || !search || !logosPath || !window.fetch) return;
      clearTimeout(timer);
      var term = search.value.trim();
      var ticket = ++asked;
      fetch(logosPath + "?q=" + encodeURIComponent(term), {
        credentials: "same-origin",
        headers: { Accept: "application/json" },
      })
        .then(function (response) {
          if (!response.ok) throw new Error("status " + response.status);
          return response.json();
        })
        .then(function (answer) {
          if (ticket !== asked) return;
          fillGrid(answer.logos || [], answer.failed);
          if (heading) {
            heading.textContent = term ? headingTemplate.replace("{q}", term) : "";
            heading.hidden = !term;
          }
        })
        .catch(function () {
          if (ticket === asked && unavailable) unavailable.hidden = false;
        });
    }

    img.addEventListener("load", fit);
    img.addEventListener("error", function () {
      img.hidden = true;
      label.hidden = false;
    });
    if (grid) {
      grid.addEventListener("change", function (event) {
        var input = event.target;
        if (!input || input.type !== "radio") return;
        suggest(input);
        update();
      });
    }
    if (search) {
      search.addEventListener("input", function () {
        clearTimeout(timer);
        timer = setTimeout(runSearch, DEBOUNCE);
      });
      search.addEventListener("keydown", function (event) {
        // Without the JSON search, Enter keeps its default (the form).
        if (event.key !== "Enter" || !grid || !logosPath || !window.fetch) return;
        event.preventDefault();
        runSearch();
      });
    }
    if (searchButton && logosPath && window.fetch) {
      searchButton.addEventListener("click", function (event) {
        event.preventDefault();
        runSearch();
      });
    }
    for (var i = 0; i < modes.length; i++) modes[i].addEventListener("change", update);
    if (coverInput) coverInput.addEventListener("input", update);
    if (picker && colorInput) {
      picker.hidden = false;
      picker.addEventListener("input", function () {
        colorInput.value = picker.value.toUpperCase();
        changed(colorInput);
        update();
      });
    }
    if (none && colorInput) {
      none.hidden = false;
      none.addEventListener("click", function () {
        colorInput.value = "";
        changed(colorInput);
        update();
      });
    }
    [title, shape, colorInput].forEach(function (input) {
      if (input) input.addEventListener("input", update);
      if (input) input.addEventListener("change", update);
    });
    var owner = box.closest("form");
    if (owner) {
      owner.addEventListener("reset", function () {
        setTimeout(update, 0);
      });
    }
    update();
  }

  var boxes = document.querySelectorAll("[data-folder]");
  for (var i = 0; i < boxes.length; i++) setUp(boxes[i]);
})();
