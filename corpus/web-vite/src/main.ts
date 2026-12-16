import "./style.css";
import { total } from "./cart";
class Till { #open = false; static count = 0; get open() { return this.#open; } toggle() { this.#open ||= true; Till.count++; } }
const till = new Till();
async function show(items: { price?: number; name: string }[]) {
  till.toggle();
  const app = document.querySelector("#app")!;
  app.textContent = `${total(items)} ${items.at(-1)?.name ?? "nothing"} ${till.open}`;
  if (items.length > 3) { const { report } = await import("./report"); app.append(report(items)); }
}
await show([{ name: "tea", price: 3 }]);
