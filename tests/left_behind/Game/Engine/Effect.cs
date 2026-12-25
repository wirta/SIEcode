using System.Numerics;
using System.Text.RegularExpressions;

namespace Drizzle.Engine;

/// <summary>A compiled effect and the parameters its file declares.</summary>
public sealed class Effect
{
    private static readonly Regex Declaration = new(
        @"^\s*(?:uniform\s+)?(?:float[234]?(?:x[234])?|int|bool|texture)\s+(\w+)\s*(?:=[^;]*)?;");

    private Effect(IEnumerable<string> names) =>
        Parameters = new EffectParameterCollection(names);

    public EffectParameterCollection Parameters { get; }

    public static Effect Load(string path)
    {
        var names = new List<string>();
        var depth = 0;
        foreach (var line in File.ReadLines(path))
        {
            var code = line.Split("//")[0];
            if (depth == 0 && Declaration.Match(code) is { Success: true } match)
            {
                names.Add(match.Groups[1].Value);
            }
            depth += code.Count(c => c == '{') - code.Count(c => c == '}');
        }
        return new Effect(names);
    }
}

public sealed class EffectParameterCollection
{
    private readonly Dictionary<string, EffectParameter> _parameters;

    internal EffectParameterCollection(IEnumerable<string> names) =>
        _parameters = names.ToDictionary(name => name, name => new EffectParameter(name));

    public EffectParameter this[string name] =>
        _parameters.TryGetValue(name, out var parameter) ? parameter : null!;
}

public sealed class EffectParameter
{
    internal EffectParameter(string name) => Name = name;

    public string Name { get; }

    public object? Value { get; private set; }

    public void SetValue(float value) => Value = value;

    public void SetValue(Vector2 value) => Value = value;
}
