using System.Diagnostics;
using System.Runtime.CompilerServices;
using System.Text;

namespace Busy;

/// Does different kinds of work, one after the other, and says how long each
/// took by its own clock. What a profiler says can be held against that.
static class Program
{
    static int Main(string[] args)
    {
        var seconds = args.Length > 0 ? double.Parse(args[0]) : 4;
        var kinds = new (string Name, Func<int> Do)[]
        {
            ("Busy.Work.Tiny", () => Work.Tiny(400_000)),
            ("Busy.Work.Sort", () => Work.Sort(4_000)),
            ("Busy.Work.Text", () => Work.Text(4_000)),
            ("Busy.Work.Throw", () => Work.Throw(60)),
            ("Busy.Work.Deep", () => Work.Deep(2_000)),
            ("Busy.Work.Later", () => Work.Later(200).Result),
        };
        var spent = new double[kinds.Length];
        var all = Stopwatch.StartNew();
        var sum = 0;
        while (all.Elapsed.TotalSeconds < seconds)
        {
            for (var i = 0; i < kinds.Length; i++)
            {
                var one = Stopwatch.StartNew();
                while (one.Elapsed.TotalMilliseconds < 5) sum += kinds[i].Do();
                spent[i] += one.Elapsed.TotalMilliseconds;
            }
        }
        var lines = kinds.Select((kind, i) => $"{kind.Name} {spent[i]:F0}");
        if (args.Length > 1) File.WriteAllLines(args[1], lines);
        return sum == 42 ? 1 : 0;
    }
}

static class Work
{
    [MethodImpl(MethodImplOptions.NoInlining)]
    public static int Tiny(int times)
    {
        var sum = 0;
        for (var i = 0; i < times; i++) sum = Step(sum, i);
        return sum;
    }

    // Too short to set up a frame, so most looks at it catch it without one.
    [MethodImpl(MethodImplOptions.NoInlining)]
    static int Step(int sum, int by) => sum * 31 + by;

    [MethodImpl(MethodImplOptions.NoInlining)]
    public static int Sort(int count)
    {
        var random = new Random(1);
        var numbers = Enumerable.Range(0, count).Select(_ => random.Next()).ToList();
        return numbers.OrderBy(number => Key(number)).Last();
    }

    static int Key(int number) => number ^ 0x5555;

    [MethodImpl(MethodImplOptions.NoInlining)]
    public static int Text(int count)
    {
        var text = new StringBuilder();
        for (var i = 0; i < count; i++) text.Append(i.ToString()).Append(new string('x', 40));
        return text.ToString().Split('x').Length;
    }

    [MethodImpl(MethodImplOptions.NoInlining)]
    public static int Throw(int times)
    {
        var caught = 0;
        for (var i = 0; i < times; i++)
        {
            try { Fail(i); }
            catch (InvalidOperationException) { caught++; }
            finally { caught += Step(0, 1); }
        }
        return caught;
    }

    [MethodImpl(MethodImplOptions.NoInlining)]
    static void Fail(int i) => throw new InvalidOperationException(i.ToString());

    [MethodImpl(MethodImplOptions.NoInlining)]
    public static int Deep(int depth) => depth == 0 ? 0 : Step(Deep(depth - 1), depth);

    public static async Task<int> Later(int times)
    {
        var sum = 0;
        for (var i = 0; i < times; i++)
        {
            await Task.Yield();
            sum += Bit(sum);
        }
        return sum;
    }

    [MethodImpl(MethodImplOptions.NoInlining)]
    static int Bit(int sum)
    {
        for (var i = 0; i < 20_000; i++) sum = sum * 31 + i;
        return sum;
    }
}
