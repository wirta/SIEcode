using System.Text.Json;
using System.Text.Json.Serialization;

namespace Drizzle;

/// <summary>The tuning values in settings.json.</summary>
[JsonUnmappedMemberHandling(JsonUnmappedMemberHandling.Disallow)]
public sealed class Settings
{
    public int StreakLength { get; init; } = 12;

    public int WindStrength { get; init; } = 2;

    public float RainDensity { get; init; } = 0.5f;

    public static Settings Load(string path) =>
        JsonSerializer.Deserialize<Settings>(File.ReadAllText(path))
        ?? throw new InvalidDataException(path + " is empty");
}
