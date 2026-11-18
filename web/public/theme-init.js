// Runs before first paint: apply the saved theme so light-theme users do not see a dark flash.
(function () {
  try {
    var saved = localStorage.getItem("xp.theme") || "dark";
    var light = saved === "light" || (saved === "system" && matchMedia("(prefers-color-scheme: light)").matches);
    document.documentElement.dataset.theme = light ? "light" : "dark";
  } catch (e) {}
})();
