using System.Resources;

namespace Phrases;

public static class Phrase
{
    private static readonly ResourceManager Words = new("Phrases.Words", typeof(Phrase).Assembly);

    public static string Say(string key) => Words.GetString(key) ?? key;
}
