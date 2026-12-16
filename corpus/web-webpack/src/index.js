class Counter { #count = 0; static made = 0; add(by) { this.#count += by ?? 1; return this; } get count() { return this.#count; } }
const people = [{ name: "a", home: { city: "x" } }, { name: "b" }];
async function main() {
  const counter = new Counter().add().add(3);
  const list = people.map(({ name, ...rest }) => `${name}: ${rest?.home?.city ?? "nowhere"}`);
  document.body.append(...list.map((line) => Object.assign(document.createElement("p"), { textContent: line })));
  for (const [key, value] of Object.entries({ count: counter.count })) console.log(key, value);
  document.body.onclick = async () => { const { late } = await import("./late.js"); console.log(late()); };
}
main();
