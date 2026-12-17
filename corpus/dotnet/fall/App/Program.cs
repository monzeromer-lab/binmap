namespace Fall;

record Order(int Number, string? Customer);

/// Stops in the way it is told to.
static class Program
{
    static async Task<int> Main(string[] args)
    {
        switch (args[0])
        {
            case "null": Console.WriteLine(Desk.Total([new(1, "Ada"), new(2, null)])); break;
            case "wrapped": Desk.Open("nowhere"); break;
            case "later": await Desk.Later(3); break;
            case "task": Task.Run(() => Desk.Total([new(1, null)])).Wait(); break;
            case "generic": new Shelf<Order>().Take(4); break;
            case "deep": Desk.Deep(1); break;
            case "quit": Environment.FailFast("the till is empty"); break;
            case "thread": Desk.Elsewhere(); break;
        }
        return 0;
    }
}

static class Desk
{
    public static int Total(List<Order> orders)
    {
        var total = 0;
        foreach (var order in orders) total += Letters(order);
        return total;
    }

    static int Letters(Order order) => order.Customer!.Length + order.Number;

    public static void Open(string name)
    {
        try { Read(name); }
        catch (Exception why) { throw new InvalidOperationException($"{name} does not open", why); }
    }

    static void Read(string name)
    {
        if (name.Length > 3)
            throw new ArgumentException("Too long a name", nameof(name));
    }

    public static async Task Later(int times)
    {
        await Task.Delay(10);
        if (times == 0)
            throw new TimeoutException("Nobody came");
        await Later(times - 1);
    }

    public static int Deep(int more) => Deep(more + 1) + more;

    public static void Elsewhere()
    {
        var thread = new Thread(() => Total([new(7, null)]));
        thread.Start();
        thread.Join();
    }
}

class Shelf<T>
{
    readonly List<T> things = [];

    public T Take(int at) => things[at];
}
