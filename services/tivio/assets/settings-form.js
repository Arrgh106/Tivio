// TV and mobile settings: counts the fields that differ from the values the
// page was loaded with and shows the count in a badge next to the header
// buttons and in a bar at the bottom ("Zurücksetzen", "Änderungen
// speichern"). Without this script the page works as before. The loaded
// values are the HTML defaults (defaultValue, defaultChecked,
// defaultSelected), which is also what form.reset() restores.
// After a refused save the form shows the submitted values as its defaults;
// data-unsaved-initial then counts as (at least) one change until the page
// is saved or reloaded. While changes are unsaved, the live search does not
// replace the form (a hint says so; it runs after a reset), and leaving the
// page asks first.
// Settings shown only while others match carry their conditions
// (data-show-if: any of the alternatives, all conditions of one, on the
// fields f:<name> of the form); they are shown or hidden as the form
// changes. Hidden settings stay in the form: unchanged they change nothing.
// With data-reset-hidden on the form (Root's integrations) a setting that
// gets hidden goes back to the value it was loaded with, so a change made
// before hiding it is never saved unseen.
// Groups and parts whose settings are all hidden are hidden too
// (data-hide-empty). Without script the page shows the state it was
// rendered with. A static file, because the Content-Security-Policy allows
// no inline scripts.
(function () {
  var dirty = 0;
  var submitting = false;
  var blocked = false;
  // The query the results on the page belong to.
  var shownQuery = null;

  function searchInput() {
    return document.getElementById("settings-q");
  }

  function changed(el) {
    if (el.type === "hidden" || el.type === "submit" || el.type === "button") return false;
    if (el.type === "checkbox" || el.type === "radio") return el.checked !== el.defaultChecked;
    if (el.tagName === "SELECT") {
      for (var i = 0; i < el.options.length; i++) {
        if (el.options[i].selected !== el.options[i].defaultSelected) return true;
      }
      return false;
    }
    return el.value !== el.defaultValue;
  }

  // The value the form shows for the field f:<name>: a switch or tick tile
  // as true/false, the chosen option, or the text; null when not in the form.
  function fieldValue(form, name) {
    var inputs = [];
    for (var i = 0; i < form.elements.length; i++) {
      if (form.elements[i].name === "f:" + name) inputs.push(form.elements[i]);
    }
    if (!inputs.length) return null;
    var first = inputs[0];
    if (first.type === "checkbox" && inputs.length === 1) return first.checked;
    if (first.type === "radio" || first.type === "checkbox") {
      for (var j = 0; j < inputs.length; j++) {
        if (inputs[j].checked) return inputs[j].value;
      }
      return "";
    }
    return first.value;
  }

  // As on the server: JavaScript truthiness, compared as text.
  function holds(condition, value) {
    if (condition.op === "truthy") return value !== null && value !== false && value !== "";
    var text = value === null ? "" : String(value);
    if (condition.op === "eq") return text === condition.value;
    if (condition.op === "ne") return text !== condition.value;
    return true;
  }

  function showIf(form, row) {
    var rule;
    try {
      rule = JSON.parse(row.getAttribute("data-show-if"));
    } catch (e) {
      return !row.hidden;
    }
    for (var a = 0; a < rule.length; a++) {
      var all = true;
      for (var c = 0; c < rule[a].length && all; c++) {
        all = holds(rule[a][c], fieldValue(form, rule[a][c].name));
      }
      if (all) return true;
    }
    return false;
  }

  // Back to the loaded values (the HTML defaults).
  function restore(row) {
    var inputs = row.querySelectorAll("input, select, textarea");
    for (var i = 0; i < inputs.length; i++) {
      var el = inputs[i];
      if (el.type === "hidden" || el.type === "submit" || el.type === "button") continue;
      if (el.type === "checkbox" || el.type === "radio") el.checked = el.defaultChecked;
      else if (el.tagName === "SELECT") {
        for (var o = 0; o < el.options.length; o++) el.options[o].selected = el.options[o].defaultSelected;
      } else el.value = el.defaultValue;
    }
  }

  // A switch with data-needs="f:<name>" works only while that switch is on:
  // otherwise it is unticked and disabled (the server renders the same).
  function applyNeeds(form) {
    var boxes = form.querySelectorAll("[data-needs]");
    for (var i = 0; i < boxes.length; i++) {
      var need = form.querySelector('[name="' + boxes[i].getAttribute("data-needs") + '"]');
      var off = !need || !need.checked;
      if (off) boxes[i].checked = false;
      boxes[i].disabled = off;
    }
  }

  function applyVisibility(form) {
    var reset = form.hasAttribute("data-reset-hidden");
    var rows = form.querySelectorAll("[data-show-if]");
    for (var i = 0; i < rows.length; i++) {
      var hide = !showIf(form, rows[i]);
      if (hide && reset) restore(rows[i]);
      rows[i].hidden = hide;
    }
    var boxes = form.querySelectorAll("[data-hide-empty]");
    for (var j = 0; j < boxes.length; j++) {
      boxes[j].hidden = !boxes[j].querySelector("[data-setting]:not([hidden])");
    }
  }

  // One change per setting, however many inputs it has.
  function count(form) {
    var n = 0;
    var rows = form.querySelectorAll("[data-setting]");
    for (var r = 0; r < rows.length; r++) {
      var inputs = rows[r].querySelectorAll("input, select, textarea");
      for (var i = 0; i < inputs.length; i++) {
        if (changed(inputs[i])) {
          n++;
          break;
        }
      }
    }
    if (form.hasAttribute("data-unsaved-initial")) n = Math.max(n, 1);
    return n;
  }

  // Access keys ([data-secret]): a stored one becomes a locked field with
  // "Ändern" (opens the empty input) and "Entfernen" (ticks the hidden box
  // entfernen=<name>, so the form sends what it sends without script). The
  // input and the box are what count as changes.
  function secretParts(field) {
    return {
      input: field.querySelector('input[type="password"]'),
      box: field.querySelector("[data-secret-remove-input]"),
      remove: field.querySelector("[data-secret-remove]"),
    };
  }

  function syncSecrets(form) {
    var fields = form.querySelectorAll("[data-secret]");
    for (var i = 0; i < fields.length; i++) {
      var field = fields[i];
      var parts = secretParts(field);
      field.classList.add("is-enhanced");
      // Typed into before (back/forward cache): keep the input open. A key
      // the server refused comes rendered open (is-editing).
      if (parts.input && parts.input.value !== "") field.classList.add("is-editing");
      var change = field.querySelector("[data-secret-change]");
      if (change) change.setAttribute("aria-expanded", field.classList.contains("is-editing") ? "true" : "false");
      if (parts.remove && parts.box) {
        parts.remove.setAttribute("aria-pressed", parts.box.checked ? "true" : "false");
      }
    }
  }

  // Back to the locked field, the input empty.
  function closeSecret(field) {
    var input = secretParts(field).input;
    field.classList.remove("is-editing");
    if (input) input.value = "";
  }

  function text(el, n) {
    return n === 1 ? el.getAttribute("data-one") : el.getAttribute("data-many").replace("{n}", n);
  }

  function update() {
    var form = document.getElementById("settings-form");
    if (form) {
      applyNeeds(form);
      applyVisibility(form);
      syncSecrets(form);
    }
    dirty = form ? count(form) : 0;
    var badge = document.querySelector("[data-unsaved-badge]");
    var bar = document.querySelector("[data-unsaved-bar]");
    if (badge) {
      badge.hidden = dirty === 0;
      if (dirty) badge.textContent = text(badge, dirty);
    }
    var hint = document.querySelector("[data-search-blocked]");
    if (!dirty && blocked) {
      blocked = false;
      var input = searchInput();
      var search = document.querySelector("[data-settings-search]");
      if (input && search && window.htmx && input.value !== shownQuery) {
        window.htmx.trigger(search, "submit");
      }
    }
    if (hint) hint.hidden = !blocked;
    if (bar) {
      bar.hidden = dirty === 0;
      if (dirty) {
        bar.querySelector("[data-unsaved-count]").textContent = dirty;
        var sub = bar.querySelector("[data-unsaved-text]");
        sub.textContent = text(sub, dirty);
      }
    }
  }

  document.addEventListener("input", function (event) {
    if (!event.target.closest || !event.target.closest("#settings-form")) return;
    // A new key typed in replaces the stored one: no longer to be removed
    // (removing wins on the server and would drop it silently).
    var secret = event.target.closest("[data-secret]");
    if (secret && event.target.value) {
      var box = secretParts(secret).box;
      if (box) box.checked = false;
    }
    update();
  });
  document.addEventListener("change", function (event) {
    if (event.target.closest && event.target.closest("#settings-form")) update();
  });
  // "reset" fires before the fields are reset.
  document.addEventListener("reset", function (event) {
    if (event.target.id !== "settings-form") return;
    var secrets = event.target.querySelectorAll("[data-secret]");
    for (var i = 0; i < secrets.length; i++) secrets[i].classList.remove("is-editing");
    setTimeout(update, 0);
  });
  document.addEventListener("click", function (event) {
    if (!event.target.closest) return;
    var secret = event.target.closest("#settings-form [data-secret]");
    if (secret) {
      var parts = secretParts(secret);
      if (event.target.closest("[data-secret-change]")) {
        // A new key replaces the stored one: no longer to be removed.
        if (parts.box) parts.box.checked = false;
        secret.classList.add("is-editing");
        if (parts.input) parts.input.focus();
        update();
        return;
      }
      if (event.target.closest("[data-secret-cancel]")) {
        // Only leaves the input: a removal mark dropped by "Ändern" stays
        // dropped (intended; "Entfernen" sets it again).
        closeSecret(secret);
        var change = secret.querySelector("[data-secret-change]");
        if (change) change.focus();
        update();
        return;
      }
      if (event.target.closest("[data-secret-remove]") && parts.box) {
        parts.box.checked = !parts.box.checked;
        // Removing wins on the server: a key typed meanwhile is dropped.
        if (parts.box.checked) closeSecret(secret);
        update();
        return;
      }
    }
    // "Verwerfen" after a refused save: leaving is what the user asked for.
    if (event.target.closest("[data-unsaved-discard]")) submitting = true;
    if (!event.target.closest("[data-unsaved-reset]")) return;
    var reload = event.target.closest("[data-unsaved-reset]").getAttribute("data-reload");
    if (reload) {
      // After a refused save the defaults are the refused values: go back to
      // the stored ones, like "Verwerfen".
      submitting = true;
      window.location.href = reload;
      return;
    }
    var form = document.getElementById("settings-form");
    if (form) form.reset();
  });
  document.addEventListener("submit", function (event) {
    if (event.target.id === "settings-form") submitting = true;
  });
  // The live search would replace the form and drop the changes.
  document.addEventListener("htmx:confirm", function (event) {
    if (!event.target.matches || !event.target.matches("[data-settings-search]")) return;
    if (dirty) {
      event.preventDefault();
      blocked = true;
      update();
      return;
    }
    var input = searchInput();
    if (input) shownQuery = input.value;
  });
  document.addEventListener("htmx:afterSettle", update);
  window.addEventListener("beforeunload", function (event) {
    if (!dirty || submitting) return;
    event.preventDefault();
    event.returnValue = "";
  });
  // Back/forward cache: the form may come back with changed values.
  window.addEventListener("pageshow", function () {
    submitting = false;
    update();
  });

  function start() {
    var input = searchInput();
    if (input) shownQuery = input.defaultValue;
    update();
  }
  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", start);
  else start();
})();

// Buttons with data-confirm ask first (window.confirm); on "yes" the form
// gets confirmed=1, which the server's own confirmation step otherwise asks
// for (without script the server shows that step as a page).
(function () {
  document.addEventListener("click", function (event) {
    var button = event.target.closest ? event.target.closest("[data-confirm]") : null;
    if (!button) return;
    if (!window.confirm(button.getAttribute("data-confirm"))) {
      event.preventDefault();
      return;
    }
    var form = button.form;
    if (form && !form.querySelector("input[name=confirmed]")) {
      var input = document.createElement("input");
      input.type = "hidden";
      input.name = "confirmed";
      input.value = "1";
      form.appendChild(input);
    }
  });
})();

// A form with data-confirm-switch asks before a save turns that switch on
// (data-confirm-was-on="0": stored off): window.confirm with
// data-confirm-text; on "yes" the form gets confirmed=1, which the server's
// own confirmation step otherwise asks for. Runs before the other submit
// handlers (capture); a "no" stops the save and them.
(function () {
  document.addEventListener("submit", function (event) {
    var form = event.target;
    var name = form.getAttribute && form.getAttribute("data-confirm-switch");
    if (!name || form.getAttribute("data-confirm-was-on") !== "0") return;
    if (form.querySelector("input[name=confirmed]")) return;
    var input = form.querySelector('input[name="' + name + '"]');
    if (!input || !input.checked || input.disabled) return;
    if (!window.confirm(form.getAttribute("data-confirm-text"))) {
      event.preventDefault();
      event.stopImmediatePropagation();
      return;
    }
    var confirmed = document.createElement("input");
    confirmed.type = "hidden";
    confirmed.name = "confirmed";
    confirmed.value = "1";
    form.appendChild(confirmed);
  }, true);
})();

// Add-a-row form (data-template-form): shows only the fields (data-tpl) of
// the chosen template. Without script all fields are shown, each with a hint
// (data-tpl-hint) naming its template; the server reads only the chosen one.
(function () {
  function start() {
    var select = document.getElementById("add-template");
    if (!select) return;
    var fields = document.querySelectorAll("[data-tpl]");
    var hints = document.querySelectorAll("[data-tpl-hint]");
    for (var h = 0; h < hints.length; h++) hints[h].style.display = "none";
    function apply() {
      for (var i = 0; i < fields.length; i++) {
        fields[i].style.display = fields[i].getAttribute("data-tpl") === select.value ? "" : "none";
      }
    }
    select.addEventListener("change", apply);
    apply();
  }
  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", start);
  else start();
})();

// A search field with a search button (data-search-input / data-search-button,
// Root's collections): Enter searches instead of saving the page. Without
// script Enter saves (the first button of the form), the button searches.
(function () {
  document.addEventListener("keydown", function (event) {
    if (event.key !== "Enter" || !event.target.closest) return;
    var input = event.target.closest("[data-search-input]");
    if (!input) return;
    var row = input.parentElement;
    var button = row ? row.querySelector("[data-search-button]") : null;
    if (!button) return;
    event.preventDefault();
    button.click();
  });
})();
