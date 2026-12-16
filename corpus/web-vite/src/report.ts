export function report(items: { name: string }[]) { return [...items].map((item) => `${item.name?.padEnd(20)}|`).join("\n"); }
