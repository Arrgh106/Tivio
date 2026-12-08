// Root's collections (Startseite → Sammlungen): the tile of each folder.
// Choosing a provider logo ([data-tile-logo]) puts its address into the
// picture field ([data-tile-cover]); typing an address drops the choice.
// The color field ([data-tile-color]) gets a color picker and a "no color"
// button (both hidden without this script). The preview ([data-tile-preview])
// follows the fields as the apps show the tile: the color as background, the
// picture centred and fitted, or edge to edge when it already has the
// tile's aspect ratio (16:9 landscape, 2:3 portrait); without a picture the
// title. Changed fields get an input event, so the bar of unsaved changes
// (settings-form.js) counts them. Without this script the page shows the
// saved tile and a chosen logo is taken on saving.
// A static file, because the Content-Security-Policy allows no inline
// scripts.
(function () {
  // How far a picture's aspect ratio may be off and still count as the tile's.
  var TOLERANCE = 0.03;
  var HEX = /^#?[0-9a-fA-F]{6}$/;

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

  function setUp(box) {
    var q = function (sel) {
      return box.querySelector(sel);
    };
    var preview = q("[data-tile-preview]");
    if (!preview) return;
    var title = q("[data-tile-title-input]");
    var coverInput = q("[data-tile-cover]");
    var logo = q("[data-tile-logo]");
    var shape = q("[data-tile-shape]");
    var colorInput = q("[data-tile-color]");
    var picker = q("[data-tile-picker]");
    var none = q("[data-tile-nocolor]");
    var fill = preview.querySelector("[data-tile-fill]");
    var img = preview.querySelector("[data-tile-img]");
    var label = preview.querySelector("[data-tile-title]");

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

    function update() {
      var landscape = shape && shape.value === "LANDSCAPE";
      preview.classList.toggle("ccoll-tile-landscape", landscape);
      preview.classList.toggle("ccoll-tile-poster", !landscape);
      var c = colorInput ? color(colorInput.value) : null;
      fill.setAttribute("fill", c || "none");
      if (picker && c) picker.value = c.toLowerCase();
      var src = coverInput ? cover(coverInput.value) : null;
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
      if (title) label.textContent = title.value;
      fit();
    }

    img.addEventListener("load", fit);
    img.addEventListener("error", function () {
      img.hidden = true;
      label.hidden = false;
    });
    if (logo) {
      logo.addEventListener("change", function () {
        if (!logo.value || !coverInput) return;
        coverInput.value = logo.getAttribute("data-logo-base") + logo.value;
        changed(coverInput);
        update();
      });
    }
    if (coverInput) {
      coverInput.addEventListener("input", function (event) {
        // Typed by hand: the address is no longer the chosen logo's.
        if (event.isTrusted && logo && logo.value) {
          var base = logo.getAttribute("data-logo-base");
          if (coverInput.value !== base + logo.value) logo.value = "";
        }
        update();
      });
    }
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
    var form = box.closest("form");
    if (form) {
      form.addEventListener("reset", function () {
        setTimeout(update, 0);
      });
    }
    update();
  }

  var boxes = document.querySelectorAll("[data-folder]");
  for (var i = 0; i < boxes.length; i++) setUp(boxes[i]);
})();
