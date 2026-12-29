// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

// Writes what each function of a C# project uses according to the compiler, for
// tests/csharp_accuracy.py, with tabs between: `fn NAME PLACE`, `other NAME` for types and their
// fields and properties, `uses KIND FROM TO PLACE`, and `unsure NAME` for a function in which
// something did not compile, such as what a package that is not referenced defines.
//
//     dotnet run -- PROJECT FILES_LIST SYMBOL,... REFERENCE_FOLDER...
//
// The project is not built. Files that do not compile alone still say most of what they use.

using Microsoft.CodeAnalysis;
using Microsoft.CodeAnalysis.CSharp;
using Microsoft.CodeAnalysis.CSharp.Syntax;

var root = Path.GetFullPath(args[0]);
var options = new CSharpParseOptions(LanguageVersion.Preview, DocumentationMode.None)
    .WithPreprocessorSymbols(args[2].Split(',').Concat(["NET", "NET5_0_OR_GREATER", "NET6_0_OR_GREATER", "NET7_0_OR_GREATER",
        "NET8_0_OR_GREATER", "NET9_0_OR_GREATER", "TRACE"]).ToArray());
var trees = File.ReadAllLines(args[1])
    .Select(path => CSharpSyntaxTree.ParseText(File.ReadAllText(Path.Combine(root, path)), options, path))
    .ToList();
trees.Add(CSharpSyntaxTree.ParseText(
    "global using System; global using System.IO; global using System.Linq; global using System.Net.Http;"
    + "global using System.Threading; global using System.Threading.Tasks; global using System.Collections.Generic;",
    options, ""));
var references = args.Skip(3)
    .SelectMany(folder => Directory.EnumerateFiles(folder, "*.dll"))
    .GroupBy(file => Path.GetFileName(file).ToLowerInvariant())
    .Select(group => MetadataReference.CreateFromFile(group.First()));
var compilation = CSharpCompilation.Create("measured", trees, references,
    new CSharpCompilationOptions(OutputKind.ConsoleApplication, allowUnsafe: true, nullableContextOptions: NullableContextOptions.Enable));

var output = new StringWriter();
var errors = 0;
foreach (var tree in trees.Where(tree => tree.FilePath != ""))
{
    var model = compilation.GetSemanticModel(tree);
    foreach (var error in model.GetDiagnostics().Where(found => found.Severity == DiagnosticSeverity.Error))
    {
        errors++;
        foreach (var above in tree.GetRoot().FindNode(error.Location.SourceSpan).AncestorsAndSelf().Where(Function))
            output.WriteLine($"unsure\t{Name(model.GetDeclaredSymbol(above))}");
    }
    foreach (var node in tree.GetRoot().DescendantNodes())
    {
        if (Function(node) && Name(model.GetDeclaredSymbol(node)) is { } declared)
            output.WriteLine($"fn\t{declared}\t{Place(node)}");
        else if (node is BaseTypeDeclarationSyntax or BasePropertyDeclarationSyntax or VariableDeclaratorSyntax or EnumMemberDeclarationSyntax
            && model.GetDeclaredSymbol(node) is INamedTypeSymbol or IPropertySymbol or IFieldSymbol or IEventSymbol
            && Name(model.GetDeclaredSymbol(node)) is { } other)
            output.WriteLine($"other\t{other}");
        ISymbol? used = node switch
        {
            IdentifierNameSyntax { IsVar: true } => null,
            // The name in `Name: value`, and that of a constructed type, which its creation says.
            IdentifierNameSyntax { Parent: NameColonSyntax or NameEqualsSyntax } => null,
            SimpleNameSyntax or BaseObjectCreationExpressionSyntax or ConstructorInitializerSyntax => Used(model.GetSymbolInfo(node)),
            _ => null,
        };
        // The map gives an attribute to the type it is written in.
        if (used is null || node.Ancestors().Any(above => above is AttributeSyntax)) continue;
        used = used.OriginalDefinition;
        if (used is IMethodSymbol { ReducedFrom: { } extension }) used = extension.OriginalDefinition;
        if (used is IMethodSymbol { MethodKind: MethodKind.Constructor }) used = used.ContainingType;
        var kind = used switch
        {
            INamedTypeSymbol => "type",
            IMethodSymbol { MethodKind: MethodKind.Ordinary or MethodKind.LocalFunction or MethodKind.ExplicitInterfaceImplementation } => "method",
            IFieldSymbol or IPropertySymbol or IEventSymbol => "member",
            _ => null,
        };
        if (kind is null || !used.Locations.Any(location => location.IsInSource)) continue;
        var owner = node.Ancestors().FirstOrDefault(above => Function(above)
            || above is BasePropertyDeclarationSyntax or BaseFieldDeclarationSyntax or BaseTypeDeclarationSyntax);
        if (owner is null || !Function(owner)) continue;
        if (Name(model.GetDeclaredSymbol(owner)) is { } from && Name(used) is { } to)
            output.WriteLine($"uses\t{kind}\t{from}\t{to}\t{Place(node)}");
    }
}
Console.OutputEncoding = System.Text.Encoding.UTF8;
Console.Write(output);
Console.WriteLine($"errors\t{errors}");

// Overloads count as one, so it does not matter which of them a passed method is.
static ISymbol? Used(SymbolInfo info) =>
    info.Symbol ?? (info.CandidateSymbols.Select(found => (found.Name, found.ContainingType?.ToString())).Distinct().Count() == 1
        ? info.CandidateSymbols[0] : null);

bool Function(SyntaxNode node) =>
    node is MethodDeclarationSyntax or LocalFunctionStatementSyntax or ConstructorDeclarationSyntax;

string Place(SyntaxNode node) =>
    $"{node.SyntaxTree.FilePath.Replace('\\', '/')}:{node.GetLocation().GetLineSpan().StartLinePosition.Line + 1}";

// The name as the map writes it: cs::Namespace::Type::Method::Local.
string? Name(ISymbol? symbol)
{
    var parts = new List<string>();
    for (; symbol is not null and not INamespaceSymbol { IsGlobalNamespace: true }; symbol = symbol.ContainingSymbol)
    {
        if (symbol is IModuleSymbol or IAssemblySymbol) break;
        if (symbol is INamedTypeSymbol { IsAnonymousType: true } or INamedTypeSymbol { IsTupleType: true }) return null;
        // What is written directly in a file belongs to its compiled Main.
        if (symbol.Name is "<Main>$" || symbol is INamedTypeSymbol { Name: "Program", IsImplicitlyDeclared: true }) continue;
        // The accessor or lambda between a local function and its owner.
        if (symbol is IMethodSymbol { MethodKind: MethodKind.LambdaMethod }) continue;
        if (symbol is IMethodSymbol { AssociatedSymbol: not null }) continue;
        var name = symbol is IMethodSymbol { MethodKind: MethodKind.Constructor } ? symbol.ContainingType.Name : symbol.Name;
        parts.Add(name[(name.LastIndexOf('.') + 1)..]);
    }
    parts.Add("cs");
    parts.Reverse();
    return string.Join("::", parts);
}
