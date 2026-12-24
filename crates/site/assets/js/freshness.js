// The days of the build and of each sync move every night and most pages do
// not. A page is served with an empty slot for each, so that it stays the
// same file from one night to the next, and the slots are filled in here.
fetch('/freshness.json')
  .then((res) => (res.ok ? res.json() : {}))
  .then((fresh) => {
    for (const slot of document.querySelectorAll('[data-fresh]')) {
      slot.innerHTML = fresh[slot.dataset.fresh] ?? ''
    }
  })
  .catch(() => {})
