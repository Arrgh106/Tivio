// Profile dialog: the preview at the top follows name, colour and avatar
// choice while editing; typing an own URL selects that choice. A static
// file, because the Content-Security-Policy allows no inline scripts. The
// form works without it.
(function () {
  function form(target) {
    return target.closest ? target.closest("[data-profile-form]") : null;
  }

  function update(f) {
    var frame = f.querySelector("[data-preview] .avatar-frame");
    if (!frame) return;
    var name = f.querySelector("[name=name]");
    var color = f.querySelector("[name=avatar_color]");
    var text = name ? name.value.trim() || name.placeholder : "";
    var label = f.querySelector("[data-preview-name]");
    if (label) label.textContent = text;
    var circle = frame.querySelector("circle");
    var letter = frame.querySelector("text");
    if (circle && color) circle.setAttribute("fill", color.value);
    if (letter) letter.textContent = text ? text.charAt(0).toUpperCase() : "";

    var chosen = f.querySelector("[name=avatar]:checked");
    var src = "";
    if (chosen && chosen.value.indexOf("id:") === 0) {
      src = chosen.getAttribute("data-image") || "";
    } else if (chosen && chosen.value === "url") {
      var url = f.querySelector("[name=avatar_url]");
      var value = url ? url.value.trim() : "";
      if (/^https:\/\/[^\s\/]\S*$/i.test(value)) src = value;
    }
    var img = frame.querySelector("img");
    if (!src) {
      if (img) img.remove();
      return;
    }
    if (!img) {
      img = document.createElement("img");
      img.alt = "";
      img.referrerPolicy = "no-referrer";
      frame.appendChild(img);
    }
    if (img.getAttribute("src") !== src) img.setAttribute("src", src);
  }

  document.addEventListener("input", function (event) {
    var f = form(event.target);
    if (!f) return;
    if (event.target.name === "avatar_url" && event.target.value.trim()) {
      var radio = f.querySelector("[name=avatar][value=url]");
      if (radio) radio.checked = true;
    }
    update(f);
  });
  document.addEventListener("change", function (event) {
    var f = form(event.target);
    if (f) update(f);
  });
})();

// "Einstellungen kopieren": "überschreiben" only counts with "Schlüssel",
// and copying needs at least one part. Without script the server checks
// both.
(function () {
  function sync(f) {
    var keys = f.querySelector("[data-copy-keys]");
    var overwrite = f.querySelector("[data-copy-overwrite]");
    if (keys && overwrite) {
      overwrite.disabled = !keys.checked;
      if (!keys.checked) overwrite.checked = false;
    }
    var submit = f.querySelector("[data-copy-submit]");
    if (submit) submit.disabled = !f.querySelector("[data-copy-part]:checked");
  }

  document.querySelectorAll("[data-copy-form]").forEach(sync);
  document.addEventListener("change", function (event) {
    var f = event.target.closest ? event.target.closest("[data-copy-form]") : null;
    if (f) sync(f);
  });
})();
