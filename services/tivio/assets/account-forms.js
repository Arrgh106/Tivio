// „Erweitert“: the forms that unfold in their card (<details
// data-account-fold>). Without script „Abbrechen“ is a link that reloads
// the page with the forms folded; with it, the form folds in place, is
// emptied (messages included) and the focus returns to its button. Opening
// a form moves the focus into its first field. A static file, because the
// Content-Security-Policy allows no inline scripts.
(function () {
  var folds = document.querySelectorAll("[data-account-fold]");
  Array.prototype.forEach.call(folds, function (fold) {
    var summary = fold.querySelector("summary");
    var form = fold.querySelector("form");
    var cancel = fold.querySelector("[data-fold-cancel]");
    if (!summary || !form) return;
    function fields() {
      return form.querySelectorAll("input:not([type=hidden]):not([hidden])");
    }
    if (cancel) {
      cancel.addEventListener("click", function (event) {
        event.preventDefault();
        Array.prototype.forEach.call(fields(), function (input) {
          input.value = "";
          input.removeAttribute("aria-invalid");
          input.removeAttribute("aria-describedby");
        });
        Array.prototype.forEach.call(
          form.querySelectorAll("[role=alert], .field-error"),
          function (message) { message.remove(); }
        );
        fold.open = false;
        summary.focus();
      });
    }
    fold.addEventListener("toggle", function () {
      if (!fold.open) return;
      var invalid = form.querySelector("[aria-invalid=true]");
      var first = invalid || fields()[0];
      if (first) first.focus();
    });
  });
})();
