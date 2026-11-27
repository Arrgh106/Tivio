// Copy buttons: <button data-copy="field-id" data-copied="Kopiert"> copies
// the value of the field with that id. A static file, because the
// Content-Security-Policy allows no inline scripts.
(function () {
  function done(button) {
    var label = button.getAttribute("data-label") || button.textContent;
    button.setAttribute("data-label", label);
    button.textContent = button.getAttribute("data-copied") || label;
    setTimeout(function () { button.textContent = label; }, 2000);
  }
  function fallback(field, button) {
    field.focus();
    field.select();
    try {
      if (document.execCommand("copy")) done(button);
    } catch (e) {}
  }
  document.addEventListener("click", function (event) {
    var button = event.target.closest && event.target.closest("[data-copy]");
    if (!button) return;
    var field = document.getElementById(button.getAttribute("data-copy"));
    if (!field) return;
    if (navigator.clipboard && window.isSecureContext) {
      navigator.clipboard.writeText(field.value).then(
        function () { done(button); },
        function () { fallback(field, button); }
      );
    } else {
      fallback(field, button);
    }
  });
  document.addEventListener("focusin", function (event) {
    if (event.target.matches && event.target.matches("[data-select-all]")) event.target.select();
  });
})();
