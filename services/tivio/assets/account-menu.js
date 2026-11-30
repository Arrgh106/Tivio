// Account menu in the navigation pill: an HTML popover, so opening, closing
// with Esc or an outside click and returning the focus to the button work
// without this script. It adds the rest of the menu-button pattern: the
// button's aria-expanded follows the panel, opening moves the focus into
// the panel (to the active profile), and the arrow keys move between the
// entries. A static file, because the Content-Security-Policy allows no
// inline scripts.
(function () {
  function items(panel) {
    return Array.prototype.slice.call(
      panel.querySelectorAll("a[href], button:not([disabled])")
    );
  }

  function setup() {
    var panel = document.querySelector("[data-account-menu]");
    var button = document.querySelector("[data-account-menu-button]");
    if (!panel || !button || !panel.showPopover) return;
    button.setAttribute("aria-expanded", "false");

    // "beforetoggle" fires synchronously, so the state is right at once.
    panel.addEventListener("beforetoggle", function (event) {
      button.setAttribute("aria-expanded", event.newState === "open" ? "true" : "false");
    });
    panel.addEventListener("toggle", function (event) {
      if (event.newState !== "open") return;
      var first = panel.querySelector("[aria-current=true]") || items(panel)[0];
      if (first) first.focus();
    });

    panel.addEventListener("keydown", function (event) {
      var key = event.key;
      if (key !== "ArrowDown" && key !== "ArrowUp" && key !== "Home" && key !== "End") return;
      var list = items(panel);
      if (!list.length) return;
      var at = list.indexOf(document.activeElement);
      var next;
      if (key === "Home") next = 0;
      else if (key === "End") next = list.length - 1;
      else if (key === "ArrowDown") next = at < 0 ? 0 : (at + 1) % list.length;
      else next = at <= 0 ? list.length - 1 : at - 1;
      event.preventDefault();
      list[next].focus();
    });
  }

  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", setup);
  } else {
    setup();
  }
})();
