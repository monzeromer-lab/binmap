namespace Far;

/// Stops in ways that a native program has trouble writing down.
static class Program
{
    static int none = 0;
    static readonly int[] few = new int[2];

    static void Main(string[] args)
    {
        switch (args[0])
        {
            case "far": Down(120); break;
            case "wrapped":
                try { Down(5); }
                catch (Exception why) { Around(150, why); }
                break;
            case "long": throw new Exception(new string('x', 9000));
            case "zero": Console.WriteLine(5 / none); break;
            case "one": Console.WriteLine(Only(args.Length + 7)); break;
            case "which": Console.WriteLine(few[args.Length] + few[args.Length + 1]); break;
            case "thread":
                var thread = new Thread(() => Down(-1));
                thread.Start();
                thread.Join();
                break;
        }
    }

    static int Down(int more)
    {
        if (more == 0)
            throw new InvalidOperationException("All the way down");
        return Down(more - 1) + Down(more - 2);
    }

    static void Around(int more, Exception why)
    {
        if (more == 0)
            throw new ApplicationException("Around it", why);
        Around(more - 1, why);
        GC.KeepAlive(why);
    }

    [System.Runtime.CompilerServices.MethodImpl(System.Runtime.CompilerServices.MethodImplOptions.NoInlining)]
    static int Only(int at)
    {
        var first = few.Length;
        Console.WriteLine(first);
        var found = few[at];
        Console.WriteLine("It was there");
        return found;
    }
}
