// What .NET's own reader says each type's method bodies and constants take,
// or, of a native compiler's .mstat, how much machine code each was made into.
using System.Reflection.Metadata; using System.Reflection.Metadata.Ecma335; using System.Reflection.PortableExecutable;
foreach (var path in args) {
  if (path.EndsWith(".mstat")) { Native(path); continue; }
  using var f = File.OpenRead(path); using var pe = new PEReader(f);
  if (!pe.HasMetadata) { Console.WriteLine($"F\t{path}\tnative"); continue; }
  var m = pe.GetMetadataReader(); var seen = new HashSet<int>(); var by = new SortedDictionary<string,long>(StringComparer.Ordinal);
  string Name(TypeDefinitionHandle h){ var t=m.GetTypeDefinition(h); while(!t.GetDeclaringType().IsNil) t=m.GetTypeDefinition(t.GetDeclaringType()); var ns=m.GetString(t.Namespace); var n=m.GetString(t.Name); return ns==""?n:ns+"."+n; }
  foreach (var h in m.TypeDefinitions) { long b=0; var t=m.GetTypeDefinition(h);
    foreach (var mh in t.GetMethods()) { var d=m.GetMethodDefinition(mh); if (d.RelativeVirtualAddress==0 || (d.ImplAttributes & System.Reflection.MethodImplAttributes.CodeTypeMask)!=0 || !seen.Add(d.RelativeVirtualAddress)) continue; b+=pe.GetMethodBody(d.RelativeVirtualAddress).Size; }
    var name=Name(h); by[name]=by.GetValueOrDefault(name)+b; }
  long constants=0; foreach (var h in m.FieldDefinitions) { var d=m.GetFieldDefinition(h); int at=d.GetRelativeVirtualAddress(); if (at==0||!seen.Add(at)) continue;
    var b=m.GetBlobReader(d.Signature); b.ReadByte(); var k=b.ReadByte();
    if (k==0x11) { var th=b.ReadTypeHandle(); if (th.Kind==HandleKind.TypeDefinition) constants+=m.GetTypeDefinition((TypeDefinitionHandle)th).GetLayout().Size; }
    else constants += k switch { 2 or 4 or 5 =>1, 3 or 6 or 7=>2, 8 or 9 or 12=>4, 10 or 11 or 13=>8, _=>0 }; }
  var c=pe.PEHeaders.CorHeader!; 
  Console.WriteLine($"F\t{path}\t{f.Length}\t{m.MetadataLength}\t{c.ResourcesDirectory.Size}\t{constants}\t{m.GetString(m.GetAssemblyDefinition().Name)}");
  foreach (var (k,v) in by) if (v>0) Console.WriteLine($"T\t{k}\t{v}");
}

static void Native(string path) {
  using var pe = new PEReader(File.OpenRead(path)); var m = pe.GetMetadataReader();
  var none = ("made by the compiler", "helpers"); var by = new SortedDictionary<string,long>(StringComparer.Ordinal);
  (string, string) Type(EntityHandle h) {
    if (h.Kind == HandleKind.TypeSpecification) { var b = m.GetBlobReader(m.GetTypeSpecification((TypeSpecificationHandle)h).Signature);
      if (b.ReadByte() != 0x15) return none; b.ReadByte(); return Type(b.ReadTypeHandle()); }
    if (h.Kind != HandleKind.TypeReference) return none;
    var t = m.GetTypeReference((TypeReferenceHandle)h); while (t.ResolutionScope.Kind == HandleKind.TypeReference) t = m.GetTypeReference((TypeReferenceHandle)t.ResolutionScope);
    var ns = m.GetString(t.Namespace); var n = m.GetString(t.Name);
    return (m.GetString(m.GetAssemblyReference((AssemblyReferenceHandle)t.ResolutionScope).Name), ns == "" ? n : ns + "." + n); }
  (string, string) Method(EntityHandle h) => h.Kind switch {
    HandleKind.MethodSpecification => Method(m.GetMethodSpecification((MethodSpecificationHandle)h).Method),
    HandleKind.MemberReference => Type(m.GetMemberReference((MemberReferenceHandle)h).Parent), _ => none };
  var list = m.MethodDefinitions.Select(m.GetMethodDefinition).First(d => m.GetString(d.Name) == "Methods");
  var il = pe.GetMethodBody(list.RelativeVirtualAddress).GetILReader();
  int Number() { var o = il.ReadByte(); return o == 0x1f ? il.ReadSByte() : o == 0x20 ? il.ReadInt32() : o - 0x16; }
  // Each is its token, its size, two sizes of what goes with it, and where its name is.
  while (il.RemainingBytes > 1) { il.ReadByte(); var (a, t) = Method(MetadataTokens.EntityHandle(il.ReadInt32()));
    var size = Number(); Number(); Number(); Number(); var k = a + "\t" + t; by[k] = by.GetValueOrDefault(k) + size; }
  foreach (var (k, v) in by) if (v > 0) Console.WriteLine($"M\t{k}\t{v}");
}
