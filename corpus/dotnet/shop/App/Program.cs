using Phrases;
using Shop.Prices;

// The compiler makes a class for the async method, and one for the lambda.
await foreach (var line in Till.Lines(3))
{
    Console.WriteLine(line);
}
Console.WriteLine(Phrase.Say("thanks"));

static class Till
{
    public static async IAsyncEnumerable<string> Lines(int count)
    {
        foreach (var entry in Enumerable.Range(0, count).Select(index => Table.At(index * 5)))
        {
            await Task.Yield();
            yield return entry.ToString();
        }
    }
}
