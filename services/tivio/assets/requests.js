// Root's page "Anfragen": the outcome of a connection test ("Verbunden")
// belongs to the address and key it was run with; once either changes it
// is cleared, so it does not speak for the new values. A static file,
// because the Content-Security-Policy allows no inline scripts.
(function () {
  document.addEventListener("input", function (event) {
    var input = event.target;
    if (!input.closest || !input.matches('input[name$=".url"], input[name^="k:"]')) return;
    var service = input.closest("[data-service]");
    if (!service) return;
    var result = document.getElementById(service.getAttribute("data-service") + "-result");
    if (result) result.textContent = "";
  });
})();
