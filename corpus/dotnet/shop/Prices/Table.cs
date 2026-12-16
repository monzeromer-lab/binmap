namespace Shop.Prices;

/// Has a nested type and a field whose starting value is in the file.
public static class Table
{
    private static readonly int[] Cents =
        [199, 250, 999, 1250, 75, 60, 2100, 310, 415, 520, 630, 745, 850, 965, 1070, 1185];

    public static Entry At(int index) => new(index, Cents[index % Cents.Length]);

    public sealed class Entry(int index, int cents)
    {
        public override string ToString() => $"{index}: {cents / 100}.{cents % 100:00}";
    }
}
