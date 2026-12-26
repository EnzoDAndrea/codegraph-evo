namespace System {
public class Object { protected object MemberwiseClone() => null; protected void Finalize() { } public static bool ReferenceEquals(object a, object b) => true; public static bool Equals(object a, object b) => true; public string ToString() => ""; public bool Equals(object o) => true; public int GetHashCode() => 0; public Type GetType() => null; }
public sealed class String : IEnumerable<char>, IComparable, IEquatable<string>, IComparable<string> { public int Length; public static string Empty; }
public static class Environment { public static string NewLine; public static string MachineName; public static string CurrentDirectory; public static int ProcessorCount; public static string GetEnvironmentVariable(string name) => null; }
public abstract class MemberInfo { public string Name; public Type DeclaringType; public Type ReflectedType; public Module Module; public int MetadataToken; public object[] GetCustomAttributes(bool b) => null; public object[] GetCustomAttributes(Type t, bool b) => null; public bool IsDefined(Type t, bool b) => true; }
public abstract class Type : MemberInfo { public static Type[] EmptyTypes; public static char Delimiter; public string FullName; public string Namespace; public string AssemblyQualifiedName; public Assembly Assembly; public Type BaseType; public Type UnderlyingSystemType; public bool IsGenericType; public bool IsGenericTypeDefinition; public bool IsGenericParameter; public bool IsConstructedGenericType; public bool ContainsGenericParameters; public bool IsValueType; public bool IsPrimitive; public bool IsClass; public bool IsInterface; public bool IsEnum; public bool IsArray; public bool IsByRef; public bool IsPointer; public bool IsAbstract; public bool IsSealed; public bool IsPublic; public bool IsNested; public bool IsVisible; public bool HasElementType; public Type[] GenericTypeArguments; public Type[] GetGenericArguments() => null; public Type[] GetGenericParameterConstraints() => null; public Type GetGenericTypeDefinition() => null; public Type GetElementType() => null; public Type MakeGenericType(params Type[] t) => null; public Type MakeArrayType() => null; public Type MakeArrayType(int n) => null; public Type[] GetInterfaces() => null; public Type GetInterface(string s) => null; public Type GetInterface(string s, bool b) => null; public static Type GetType(string s) => null; public static Type GetType(string s, bool b) => null; public static Type GetType(string s, bool b, bool c) => null; public bool IsAssignableFrom(Type t) => true; public bool IsSubclassOf(Type t) => true; public bool IsInstanceOfType(object o) => true; public FieldInfo GetField(string s) => null; public FieldInfo[] GetFields() => null; public PropertyInfo GetProperty(string s) => null; public PropertyInfo[] GetProperties() => null; public MethodInfo GetMethod(string s) => null; public MethodInfo GetMethod(string s, Type[] t) => null; public MethodInfo[] GetMethods() => null; public ConstructorInfo GetConstructor(Type[] t) => null; public ConstructorInfo[] GetConstructors() => null; }
public abstract class FieldInfo : MemberInfo { public Type FieldType; public bool IsStatic; public bool IsPublic; public bool IsPrivate; public bool IsInitOnly; public bool IsLiteral; public object GetValue(object o) => null; public void SetValue(object o, object v) { } public object GetRawConstantValue() => null; }
public abstract class PropertyInfo : MemberInfo { public Type PropertyType; public MethodInfo GetMethod; public MethodInfo SetMethod; public bool CanRead; public bool CanWrite; public MethodInfo GetGetMethod() => null; public MethodInfo GetGetMethod(bool b) => null; public MethodInfo GetSetMethod() => null; public MethodInfo GetSetMethod(bool b) => null; public ParameterInfo[] GetIndexParameters() => null; public object GetValue(object o) => null; public object GetValue(object o, object[] i) => null; public void SetValue(object o, object v) { } public void SetValue(object o, object v, object[] i) { } }
public abstract class MethodBase : MemberInfo { public bool IsStatic; public bool IsPublic; public bool IsPrivate; public bool IsVirtual; public bool IsAbstract; public bool IsFinal; public bool IsConstructor; public bool IsSpecialName; public bool IsGenericMethod; public bool IsGenericMethodDefinition; public bool ContainsGenericParameters; public ParameterInfo[] GetParameters() => null; public Type[] GetGenericArguments() => null; public object Invoke(object o, object[] a) => null; public static MethodBase GetCurrentMethod() => null; }
public abstract class MethodInfo : MethodBase { public Type ReturnType; public ParameterInfo ReturnParameter; public MethodInfo GetBaseDefinition() => null; public MethodInfo GetGenericMethodDefinition() => null; public MethodInfo MakeGenericMethod(params Type[] t) => null; public Delegate CreateDelegate(Type t) => null; public Delegate CreateDelegate(Type t, object o) => null; }
public abstract class ConstructorInfo : MethodBase { public object Invoke(object[] a) => null; }
public class ParameterInfo { public string Name; public Type ParameterType; public MemberInfo Member; public int Position; public bool IsOut; public bool IsIn; public bool IsOptional; public bool HasDefaultValue; public object DefaultValue; public object RawDefaultValue; }
public sealed class JsonDocument : IDisposable { public JsonElement RootElement; public static JsonDocument Parse(object s, object o = null) => null; public void Dispose() { } }
public struct JsonElement { public JsonValueKind ValueKind; public JsonElement this[int i] => null; public ArrayEnumerator EnumerateArray() => null; public ObjectEnumerator EnumerateObject() => null; public JsonElement GetProperty(string s) => null; public bool TryGetProperty(string s, out JsonElement e) => true; public string GetString() => null; public bool GetBoolean() => true; public int GetInt32() => 0; public long GetInt64() => 0; public double GetDouble() => 0; public decimal GetDecimal() => 0; public string GetRawText() => null; public int GetArrayLength() => 0; public JsonElement Clone() => null; }
public struct ArrayEnumerator : IEnumerable<JsonElement> { }
public struct ObjectEnumerator : IEnumerable<JsonProperty> { }
public struct JsonProperty { public string Name; public JsonElement Value; }
public class Delegate { }
public interface IDisposable { void Dispose(); }
public interface IAsyncDisposable { ValueTask DisposeAsync(); }
public interface IComparable { int CompareTo(object o); }
public interface IComparable<in T> { int CompareTo(T o); }
public interface IComparer<in T> { int Compare(T a, T b); }
public interface IEqualityComparer<in T> { bool Equals(T a, T b); int GetHashCode(T t); }
public abstract class StringComparer : IComparer, IEqualityComparer, IComparer<string>, IEqualityComparer<string> { public static StringComparer Ordinal; public static StringComparer OrdinalIgnoreCase; public static StringComparer InvariantCulture; public static StringComparer InvariantCultureIgnoreCase; public static StringComparer CurrentCulture; public static StringComparer CurrentCultureIgnoreCase; public static StringComparer Create(CultureInfo c, bool b) => null; public static StringComparer FromComparison(StringComparison c) => null; public int Compare(string a, string b) => 0; public bool Equals(string a, string b) => true; public int GetHashCode(string s) => 0; }
public abstract class Comparer<T> : IComparer, IComparer<T> { public static Comparer<T> Default; public static Comparer<T> Create(Comparison<T> c) => null; public int Compare(T a, T b) => 0; }
public abstract class EqualityComparer<T> : IEqualityComparer, IEqualityComparer<T> { public static EqualityComparer<T> Default; public bool Equals(T a, T b) => true; public int GetHashCode(T t) => 0; }
public interface IEquatable<T> { bool Equals(T o); }
public interface IFormattable { string ToString(string format, IFormatProvider provider); }
public interface IFormatProvider { object GetFormat(Type t); }
public interface ICustomFormatter { }
public class CultureInfo : IFormatProvider { public static CultureInfo InvariantCulture; public static CultureInfo CurrentCulture; }
public class NumberFormatInfo : IFormatProvider { }
public class Exception { public string Message; public Exception InnerException; public string StackTrace; }
public class SystemException : Exception { }
public class ArgumentException : SystemException { }
public class ArgumentNullException : ArgumentException { }
public class ArgumentOutOfRangeException : ArgumentException { }
public class InvalidOperationException : SystemException { }
public class NotSupportedException : SystemException { }
public class NotImplementedException : SystemException { }
public class AggregateException : Exception { }
public class DivideByZeroException : SystemException { }
public class FormatException : SystemException { }
public class NullReferenceException : SystemException { }
public class Attribute { }
public class Enum : IComparable, IFormattable { public bool HasFlag(Enum e) => true; public static object Parse(Type t, string s) => null; public static string GetName(Type t, object o) => null; public static string[] GetNames(Type t) => null; public static Array GetValues(Type t) => null; public static bool IsDefined(Type t, object o) => true; public static object ToObject(Type t, object o) => null; public static Type GetUnderlyingType(Type t) => null; public static string Format(Type t, object o, string f) => null; }
public struct DateTime : IFormattable, IComparable, IComparable<DateTime>, IEquatable<DateTime> { public static DateTime Now; public static DateTime UtcNow; }
public struct DateTimeOffset : IFormattable, IComparable, IComparable<DateTimeOffset>, IEquatable<DateTimeOffset> { public static implicit operator DateTimeOffset(DateTime d) => null; public static DateTimeOffset Now; public static DateTimeOffset UtcNow; public static DateTimeOffset MinValue; public static DateTimeOffset MaxValue; public DateTime UtcDateTime; public DateTime DateTime; public DateTime LocalDateTime; public DateTimeOffset ToUniversalTime() => null; public DateTimeOffset ToLocalTime() => null; }
public struct TimeSpan : IFormattable, IComparable, IComparable<TimeSpan>, IEquatable<TimeSpan> { public static TimeSpan Zero; public static TimeSpan FromSeconds(double d) => Zero; public static TimeSpan FromMilliseconds(double d) => Zero; }
public struct Guid : IFormattable, IComparable, IComparable<Guid>, IEquatable<Guid> { public static Guid NewGuid() => null; public static Guid Empty; }
public struct CancellationToken : IEquatable<CancellationToken> { public CancellationToken(bool c) { } public static CancellationToken None; public bool IsCancellationRequested; public bool CanBeCanceled; public void ThrowIfCancellationRequested() { } public CancellationTokenRegistration Register(Action a) => null; public CancellationTokenRegistration Register(Action<object> a, object o) => null; }
public class CancellationTokenSource : IDisposable { public CancellationTokenSource() { } public CancellationTokenSource(int n) { } public CancellationTokenSource(TimeSpan t) { } public CancellationToken Token; public bool IsCancellationRequested; public void Cancel() { } public void Cancel(bool b) { } public void CancelAfter(int n) { } public void CancelAfter(TimeSpan t) { } public bool TryReset() => true; public void Dispose() { } public static CancellationTokenSource CreateLinkedTokenSource(params CancellationToken[] l) => null; }
public class Lazy<T> { public Lazy(Func<T> f) { } public T Value; }
public class Tuple<A, B> : IComparable { public A Item1; public B Item2; }
public class ArrayOf<T> : IList<T>, IReadOnlyList<T> { public int Length; public ArrayOf<T> Clone() => null; }
public class Array : IEnumerable { public static T[] Empty<T>() => null; }
public struct Span<T> { public int Length; }
public struct ReadOnlySpan<T> { public int Length; }
public static class MemoryExtensions { public static Span<T> AsSpan<T>(this T[] a) => null; public static Span<T> AsSpan<T>(this T[] a, int s) => null; public static Span<T> AsSpan<T>(this T[] a, int s, int l) => null; public static ReadOnlySpan<char> AsSpan(this string s) => null; }
public interface IEnumerator<out T> : IDisposable { T Current { get; } bool MoveNext(); }
public interface IEnumerable { }
public interface IEnumerable<out T> : IEnumerable { IEnumerator<T> GetEnumerator(); }
public interface IQueryable<out T> : IEnumerable<T> { }
public interface IOrderedEnumerable<out T> : IEnumerable<T> { }
public interface ICollection<T> : IEnumerable<T> { int Count { get; } void Add(T t); bool Remove(T t); void Clear(); bool Contains(T t); }
public interface IReadOnlyCollection<out T> : IEnumerable<T> { int Count { get; } }
public interface IList<T> : ICollection<T> { T this[int i] { get; } int IndexOf(T t); void Insert(int i, T t); void RemoveAt(int i); }
public interface IReadOnlyList<out T> : IReadOnlyCollection<T> { T this[int i] { get; } }
public interface ISet<T> : ICollection<T> { }
public interface IDictionary<K, V> : ICollection<KeyValuePair<K, V>> { V this[K k] { get; } ICollection<K> Keys { get; } ICollection<V> Values { get; } bool TryGetValue(K k, out V v); bool ContainsKey(K k); void Add(K k, V v); bool Remove(K k); }
public interface IReadOnlyDictionary<K, V> : IReadOnlyCollection<KeyValuePair<K, V>> { V this[K k] { get; } IEnumerable<K> Keys { get; } IEnumerable<V> Values { get; } bool TryGetValue(K k, out V v); bool ContainsKey(K k); }
public class List<T> : IList<T>, IReadOnlyList<T> { public List() { } public List(int n) { } public List(IEnumerable<T> e) { } public void AddRange(IEnumerable<T> e) { } public void ForEach(Action<T> a) { } public T Find(Predicate<T> p) => null; public List<T> FindAll(Predicate<T> p) => null; public T FindLast(Predicate<T> p) => null; public bool Exists(Predicate<T> p) => true; public int FindIndex(Predicate<T> p) => 0; public int RemoveAll(Predicate<T> p) => 0; public bool TrueForAll(Predicate<T> p) => true; public T[] ToArray() => null; public void Sort() { } public List<T> GetRange(int a, int b) => null; }
public class LinkedList<T> : ICollection<T>, IReadOnlyCollection<T> { }
public class HashSet<T> : ISet<T>, IReadOnlyCollection<T> { public HashSet() { } public HashSet(IEnumerable<T> e) { } }
public class SortedSet<T> : ISet<T>, IReadOnlyCollection<T> { }
public class Queue<T> : IReadOnlyCollection<T> { public T Dequeue() => null; public void Enqueue(T t) { } public T Peek() => null; public bool TryDequeue(out T t) => true; }
public class ConcurrentQueue<T> : IReadOnlyCollection<T> { public bool TryDequeue(out T t) => true; public bool TryPeek(out T t) => true; public void Enqueue(T t) { } }
public class ConcurrentBag<T> : IReadOnlyCollection<T> { public void Add(T t) { } public bool TryTake(out T t) => true; }
public class Stack<T> : IReadOnlyCollection<T> { public T Pop() => null; public T Peek() => null; public void Push(T t) { } }
public class Dictionary<K, V> : IDictionary<K, V>, IReadOnlyDictionary<K, V> { public bool TryAdd(K k, V v) => true; }
public class SortedDictionary<K, V> : IDictionary<K, V>, IReadOnlyDictionary<K, V> { }
public class ConcurrentDictionary<K, V> : IDictionary<K, V>, IReadOnlyDictionary<K, V> { public V GetOrAdd(K k, Func<K, V> f) => null; public V GetOrAdd(K k, V v) => null; public bool TryAdd(K k, V v) => true; public bool TryRemove(K k, out V v) => true; public V AddOrUpdate(K k, V v, Func<K, V, V> f) => null; }
public struct KeyValuePair<K, V> { public K Key; public V Value; }
public class Task : IDisposable { public static Task CompletedTask; public void Wait() { } public Task ConfigureAwait(bool b) => null; public static Task<T> FromResult<T>(T t) => null; public static Task Run(Action a) => null; public static Task Delay(int ms) => null; }
public class Task<T> : Task { public T Result; public Task<T> ConfigureAwait(bool b) => null; public Task<R> ContinueWith<R>(Func<Task<T>, R> f) => null; }
public struct ValueTask : IEquatable<ValueTask> { public ValueTask ConfigureAwait(bool b) => null; }
public struct ValueTask<T> : IEquatable<ValueTask<T>> { public T Result; public ValueTask<T> ConfigureAwait(bool b) => null; }
public class ThreadLocal<T> : IDisposable { public T Value; }
public class AsyncLocal<T> { public T Value; }
public class TextWriter : IDisposable, IAsyncDisposable { public void Write(string s) { } public void WriteLine(string s) { } }
public class StringWriter : TextWriter { public StringBuilder GetStringBuilder() => null; public StringWriter() { } public StringWriter(IFormatProvider p) { } }
public class StreamWriter : TextWriter { }
public class TextReader : IDisposable { }
public class StringReader : TextReader { }
public class Stream : IDisposable, IAsyncDisposable { }
public class MemoryStream : Stream { }
public class StringBuilder { public StringBuilder Append(object o) => null; public StringBuilder AppendLine(string s) => null; public int Length; }
public class Activity : IDisposable { public static Activity Current; }
public interface IGrouping<out K, out T> : IEnumerable<T> { K Key { get; } }
public static class Enumerable {
  public static IEnumerable<T> Where<T>(this IEnumerable<T> s, Func<T, bool> p) => null;
  public static IEnumerable<T> Where<T>(this IEnumerable<T> s, Func<T, int, bool> p) => null;
  public static IEnumerable<R> Select<T, R>(this IEnumerable<T> s, Func<T, R> f) => null;
  public static IEnumerable<R> Select<T, R>(this IEnumerable<T> s, Func<T, int, R> f) => null;
  public static IEnumerable<R> SelectMany<T, R>(this IEnumerable<T> s, Func<T, IEnumerable<R>> f) => null;
  public static IEnumerable<R> OfType<R>(this IEnumerable s) => null;
  public static IEnumerable<R> Cast<R>(this IEnumerable s) => null;
  public static T First<T>(this IEnumerable<T> s) => null;
  public static T First<T>(this IEnumerable<T> s, Func<T, bool> p) => null;
  public static T FirstOrDefault<T>(this IEnumerable<T> s) => null;
  public static T FirstOrDefault<T>(this IEnumerable<T> s, Func<T, bool> p) => null;
  public static T Last<T>(this IEnumerable<T> s) => null;
  public static T Last<T>(this IEnumerable<T> s, Func<T, bool> p) => null;
  public static T LastOrDefault<T>(this IEnumerable<T> s) => null;
  public static T LastOrDefault<T>(this IEnumerable<T> s, Func<T, bool> p) => null;
  public static T Single<T>(this IEnumerable<T> s) => null;
  public static T Single<T>(this IEnumerable<T> s, Func<T, bool> p) => null;
  public static T SingleOrDefault<T>(this IEnumerable<T> s) => null;
  public static T SingleOrDefault<T>(this IEnumerable<T> s, Func<T, bool> p) => null;
  public static T ElementAt<T>(this IEnumerable<T> s, int i) => null;
  public static bool Any<T>(this IEnumerable<T> s) => true;
  public static bool Any<T>(this IEnumerable<T> s, Func<T, bool> p) => true;
  public static bool All<T>(this IEnumerable<T> s, Func<T, bool> p) => true;
  public static int Count<T>(this IEnumerable<T> s) => 0;
  public static int Count<T>(this IEnumerable<T> s, Func<T, bool> p) => 0;
  public static R Sum<T, R>(this IEnumerable<T> s, Func<T, R> f) => null;
  public static R Max<T, R>(this IEnumerable<T> s, Func<T, R> f) => null;
  public static R Min<T, R>(this IEnumerable<T> s, Func<T, R> f) => null;
  public static R Average<T, R>(this IEnumerable<T> s, Func<T, R> f) => null;
  public static T MaxBy<T, R>(this IEnumerable<T> s, Func<T, R> f) => null;
  public static T MinBy<T, R>(this IEnumerable<T> s, Func<T, R> f) => null;
  public static A Aggregate<T, A>(this IEnumerable<T> s, A a, Func<A, T, A> f) => null;
  public static IOrderedEnumerable<T> OrderBy<T, R>(this IEnumerable<T> s, Func<T, R> f) => null;
  public static IOrderedEnumerable<T> OrderByDescending<T, R>(this IEnumerable<T> s, Func<T, R> f) => null;
  public static IOrderedEnumerable<T> ThenBy<T, R>(this IOrderedEnumerable<T> s, Func<T, R> f) => null;
  public static IEnumerable<IGrouping<K, T>> GroupBy<T, K>(this IEnumerable<T> s, Func<T, K> f) => null;
  public static Dictionary<K, T> ToDictionary<T, K>(this IEnumerable<T> s, Func<T, K> f) => null;
  public static Dictionary<K, V> ToDictionary<T, K, V>(this IEnumerable<T> s, Func<T, K> f, Func<T, V> g) => null;
  public static List<T> ToList<T>(this IEnumerable<T> s) => null;
  public static T[] ToArray<T>(this IEnumerable<T> s) => null;
  public static HashSet<T> ToHashSet<T>(this IEnumerable<T> s) => null;
  public static IEnumerable<T> Distinct<T>(this IEnumerable<T> s) => null;
  public static IEnumerable<T> Concat<T>(this IEnumerable<T> s, IEnumerable<T> o) => null;
  public static IEnumerable<T> Union<T>(this IEnumerable<T> s, IEnumerable<T> o) => null;
  public static IEnumerable<T> Except<T>(this IEnumerable<T> s, IEnumerable<T> o) => null;
  public static IEnumerable<T> Append<T>(this IEnumerable<T> s, T t) => null;
  public static IEnumerable<T> Prepend<T>(this IEnumerable<T> s, T t) => null;
  public static IEnumerable<T> Reverse<T>(this IEnumerable<T> s) => null;
  public static IEnumerable<T> Skip<T>(this IEnumerable<T> s, int n) => null;
  public static IEnumerable<T> Take<T>(this IEnumerable<T> s, int n) => null;
  public static IEnumerable<T> SkipWhile<T>(this IEnumerable<T> s, Func<T, bool> p) => null;
  public static IEnumerable<T> TakeWhile<T>(this IEnumerable<T> s, Func<T, bool> p) => null;
  public static IEnumerable<T> AsEnumerable<T>(this IEnumerable<T> s) => null;
  public static IEnumerable<T> DefaultIfEmpty<T>(this IEnumerable<T> s) => null;
  public static IEnumerable<T> Repeat<T>(T t, int n) => null;
  public static IEnumerable<int> Range(int a, int b) => null;
  public static IEnumerable<T> Empty<T>() => null;
  public static bool Contains<T>(this IEnumerable<T> s, T t) => true;
  public static bool SequenceEqual<T>(this IEnumerable<T> s, IEnumerable<T> o) => true;
}
}
