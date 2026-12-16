export const total = (items: { price?: number }[]) => items.reduce((sum, { price = 0, ...rest }) => sum + price + Object.keys({ ...rest }).length, 0);
