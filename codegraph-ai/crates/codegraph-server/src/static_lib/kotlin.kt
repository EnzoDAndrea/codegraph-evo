package kotlin

open class Any { open fun equals(other: Any?): Boolean; open fun hashCode(): Int; open fun toString(): String }
interface Comparable<in T> { fun compareTo(other: T): Int }
interface CharSequence { val length: Int; fun get(index: Int): Char; fun subSequence(startIndex: Int, endIndex: Int): CharSequence }
class String : Comparable<String>, CharSequence { companion object { val CASE_INSENSITIVE_ORDER: Any }; fun plus(other: Any?): String }
class Boolean : Comparable<Boolean> { companion object; fun not(): Boolean; fun and(other: Boolean): Boolean; fun or(other: Boolean): Boolean }
class Char : Comparable<Char> { fun plus(other: Int): Char; fun minus(other: Int): Char; fun minus(other: Char): Int; fun inc(): Char; fun dec(): Char; companion object { val MAX_VALUE: Char; val MIN_VALUE: Char }; val code: Int; fun isUpperCase(): Boolean }
open class Number { fun toInt(): Int; fun toLong(): Long; fun toDouble(): Double; fun toFloat(): Float; fun toShort(): Short; fun toByte(): Byte }
class Int : Number, Comparable<Int> { fun shl(bitCount: Int): Int; fun shr(bitCount: Int): Int; fun ushr(bitCount: Int): Int; fun and(other: Int): Int; fun or(other: Int): Int; fun xor(other: Int): Int; fun inv(): Int; companion object { val MAX_VALUE: Int; val MIN_VALUE: Int } }
class Long : Number, Comparable<Long> { fun shl(bitCount: Int): Long; fun shr(bitCount: Int): Long; fun ushr(bitCount: Int): Long; fun and(other: Long): Long; fun or(other: Long): Long; fun xor(other: Long): Long; fun inv(): Long; companion object { val MAX_VALUE: Long; val MIN_VALUE: Long } }
class Short : Number, Comparable<Short> { companion object { val MAX_VALUE: Short; val MIN_VALUE: Short } }
class Byte : Number, Comparable<Byte> { companion object { val MAX_VALUE: Byte; val MIN_VALUE: Byte } }
class Float : Number, Comparable<Float> { companion object { val MAX_VALUE: Float; val MIN_VALUE: Float } }
class Double : Number, Comparable<Double> { companion object { val MAX_VALUE: Double; val MIN_VALUE: Double } }
class UInt : Comparable<UInt> { fun toInt(): Int; fun toLong(): Long }
class ULong : Comparable<ULong> { fun toInt(): Int; fun toLong(): Long }
class Unit
class Nothing
interface Annotation
open class Enum<E> : Comparable<E> { val name: String; val ordinal: Int }
open class Throwable { val message: String?; val cause: Throwable?; val stackTraceToString: String }
open class Exception : Throwable
open class Error : Throwable
open class RuntimeException : Exception
open class IllegalArgumentException : RuntimeException
open class IllegalStateException : RuntimeException
open class NullPointerException : RuntimeException
open class UnsupportedOperationException : RuntimeException
open class IndexOutOfBoundsException : RuntimeException
open class NoSuchElementException : RuntimeException
open class ClassCastException : RuntimeException
open class NumberFormatException : IllegalArgumentException
open class AssertionError : Error
class Array<T> { val size: Int; fun get(index: Int): T; fun set(index: Int, value: T): Unit }
class IntArray { val size: Int; fun get(index: Int): Int }
class CharArray { val size: Int; fun get(index: Int): Char }
class ByteArray { val size: Int; fun get(index: Int): Byte }
class Pair<out A, out B>(val first: A, val second: B) { fun component1(): A; fun component2(): B }
class Triple<out A, out B, out C>(val first: A, val second: B, val third: C) { fun component1(): A; fun component2(): B; fun component3(): C }
interface Lazy<out T> { val value: T }
class Result<out T> { fun getOrNull(): T?; fun exceptionOrNull(): Throwable? }
open class StringBuilder : CharSequence, Appendable { fun append(value: Any?): StringBuilder; fun appendLine(value: Any?): StringBuilder; fun insert(index: Int, value: Any?): StringBuilder; fun setLength(n: Int): Unit }

interface KClassifier
interface KDeclarationContainer
interface KAnnotatedElement
class KClass<T> : KClassifier, KDeclarationContainer, KAnnotatedElement { val simpleName: String?; val qualifiedName: String?; val typeParameters: List<KTypeParameter>; val starProjectedType: KType; fun isInstance(value: Any?): Boolean }
interface KType { val classifier: KClassifier?; val arguments: List<KTypeProjection>; val isMarkedNullable: Boolean }
class KTypeProjection { val type: KType? }
interface KTypeParameter : KClassifier { val name: String; val upperBounds: List<KType> }
interface KParameter { val name: String?; val type: KType }
interface KCallable<out R> { val name: String; val returnType: KType; val parameters: List<KParameter>; val typeParameters: List<KTypeParameter> }
interface KFunction<out R> : KCallable<R>
interface KProperty<out R> : KCallable<R>
fun KType.withNullability(nullable: Boolean): KType
fun <R> typeOf(): KType

interface Iterator<out T> { fun next(): T; fun hasNext(): Boolean }
interface Iterable<out T> { fun iterator(): Iterator<T> }
interface MutableIterable<out T> : Iterable<T>
interface Collection<out T> : Iterable<T> { val size: Int; fun isEmpty(): Boolean; fun contains(element: T): Boolean; fun containsAll(elements: Collection<T>): Boolean }
interface MutableCollection<T> : Collection<T>, MutableIterable<T> { fun add(element: T): Boolean; fun addAll(elements: Collection<T>): Boolean; fun remove(element: T): Boolean; fun clear(): Unit; fun removeAll(elements: Collection<T>): Boolean; fun retainAll(elements: Collection<T>): Boolean }
interface List<out T> : Collection<T> { fun get(index: Int): T; fun indexOf(element: T): Int; fun lastIndexOf(element: T): Int; fun subList(fromIndex: Int, toIndex: Int): List<T> }
interface MutableList<T> : List<T>, MutableCollection<T> { fun add(index: Int, element: T): Unit; fun set(index: Int, element: T): T; fun removeAt(index: Int): T }
interface Set<out T> : Collection<T>
interface MutableSet<T> : Set<T>, MutableCollection<T>
open class ArrayList<T> : MutableList<T>
open class ArrayDeque<T> : MutableList<T> { fun first(): T; fun last(): T; fun addFirst(element: T): Unit; fun addLast(element: T): Unit; fun removeFirst(): T; fun removeLast(): T }
open class HashSet<T> : MutableSet<T>
open class LinkedHashSet<T> : HashSet<T>
open class TreeSet<T> : MutableSet<T>
interface Map<K, out V> { val size: Int; val keys: Set<K>; val values: Collection<V>; val entries: Set<Map.Entry<K, V>>; fun get(key: K): V?; fun isEmpty(): Boolean; fun containsKey(key: K): Boolean; fun containsValue(value: V): Boolean
  interface Entry<out K, out V> { val key: K; val value: V; fun component1(): K; fun component2(): V }
}
interface MutableMap<K, V> : Map<K, V> { fun put(key: K, value: V): V?; fun putAll(from: Map<K, V>): Unit; fun remove(key: K): V?; fun clear(): Unit }
open class HashMap<K, V> : MutableMap<K, V>
open class LinkedHashMap<K, V> : HashMap<K, V>
open class TreeMap<K, V> : MutableMap<K, V>
interface Sequence<out T> { fun iterator(): Iterator<T> }
class IndexedValue<out T>(val index: Int, val value: T) { fun component1(): Int; fun component2(): T }
open class IntRange : Iterable<Int> { val first: Int; val last: Int }

fun Any?.toString(): String
fun Any?.hashCode(): Int
fun <T, R> T.let(block: (T) -> R): R
fun <T, R> T.run(block: T.() -> R): R
fun <T> T.apply(block: T.() -> Unit): T
fun <T> T.also(block: (T) -> Unit): T
fun <T> T.takeIf(predicate: (T) -> Boolean): T?
fun <T> T.takeUnless(predicate: (T) -> Boolean): T?
fun <T, R> with(receiver: T, block: T.() -> R): R
fun <A, R> context(with: A, block: () -> R): R
fun <A, B, R> context(a: A, b: B, block: () -> R): R
fun <A, B, C, R> context(a: A, b: B, c: C, block: () -> R): R
fun <R> run(block: () -> R): R
fun <R> runCatching(block: () -> R): Result<R>
fun <T> lazy(initializer: () -> T): Lazy<T>
fun <T> lazyOf(value: T): Lazy<T>
fun <T> requireNotNull(value: T?): T
fun <T> requireNotNull(value: T?, lazyMessage: () -> Any): T
fun <T> checkNotNull(value: T?): T
fun <T> checkNotNull(value: T?, lazyMessage: () -> Any): T
fun require(value: Boolean): Unit
fun require(value: Boolean, lazyMessage: () -> Any): Unit
fun check(value: Boolean): Unit
fun check(value: Boolean, lazyMessage: () -> Any): Unit
fun error(message: Any): Nothing
fun repeat(times: Int, action: (Int) -> Unit): Unit
fun <T> synchronized(lock: Any, block: () -> T): T
fun println(message: Any?): Unit
fun print(message: Any?): Unit
fun buildString(builderAction: StringBuilder.() -> Unit): String
fun <T> listOf(vararg elements: T): List<T>
fun <T> mutableListOf(vararg elements: T): MutableList<T>
fun <T> arrayListOf(vararg elements: T): ArrayList<T>
fun <T> listOfNotNull(vararg elements: T?): List<T>
fun <T> emptyList(): List<T>
fun <T> setOf(vararg elements: T): Set<T>
fun <T> mutableSetOf(vararg elements: T): MutableSet<T>
fun <T> linkedSetOf(vararg elements: T): LinkedHashSet<T>
fun <T> hashSetOf(vararg elements: T): HashSet<T>
fun <T> emptySet(): Set<T>
fun <K, V> mapOf(vararg pairs: Pair<K, V>): Map<K, V>
fun <K, V> mutableMapOf(vararg pairs: Pair<K, V>): MutableMap<K, V>
fun <K, V> linkedMapOf(vararg pairs: Pair<K, V>): LinkedHashMap<K, V>
fun <K, V> hashMapOf(vararg pairs: Pair<K, V>): HashMap<K, V>
fun <K, V> emptyMap(): Map<K, V>
fun <T> sequenceOf(vararg elements: T): Sequence<T>
fun <T> emptySequence(): Sequence<T>
fun <T> arrayOf(vararg elements: T): Array<T>
fun <T> emptyArray(): Array<T>
fun <T> arrayOfNulls(size: Int): Array<T?>
fun <T> buildList(builderAction: MutableList<T>.() -> Unit): List<T>
fun <T> buildSet(builderAction: MutableSet<T>.() -> Unit): Set<T>
fun <K, V> buildMap(builderAction: MutableMap<K, V>.() -> Unit): Map<K, V>
fun <A, B> A.to(that: B): Pair<A, B>

fun <K, V, R> Map<K, V>.map(transform: (Map.Entry<K, V>) -> R): List<R>
fun <K, V, R> Map<K, V>.mapNotNull(transform: (Map.Entry<K, V>) -> R?): List<R>
fun <K, V, R> Map<K, V>.flatMap(transform: (Map.Entry<K, V>) -> Iterable<R>): List<R>
fun <K, V> Map<K, V>.forEach(action: (Map.Entry<K, V>) -> Unit): Unit
fun <K, V> Map<K, V>.forEach(action: (K, V) -> Unit): Unit
fun <K, V> Map<K, V>.onEach(action: (Map.Entry<K, V>) -> Unit): Map<K, V>
fun <K, V> Map<K, V>.filter(predicate: (Map.Entry<K, V>) -> Boolean): Map<K, V>
fun <K, V> Map<K, V>.filterNot(predicate: (Map.Entry<K, V>) -> Boolean): Map<K, V>
fun <K, V> Map<K, V>.filterKeys(predicate: (K) -> Boolean): Map<K, V>
fun <K, V> Map<K, V>.filterValues(predicate: (V) -> Boolean): Map<K, V>
fun <K, V, R> Map<K, V>.mapValues(transform: (Map.Entry<K, V>) -> R): Map<K, R>
fun <K, V, R> Map<K, V>.mapKeys(transform: (Map.Entry<K, V>) -> R): Map<R, V>
fun <K, V> Map<K, V>.any(predicate: (Map.Entry<K, V>) -> Boolean): Boolean
fun <K, V> Map<K, V>.all(predicate: (Map.Entry<K, V>) -> Boolean): Boolean
fun <K, V> Map<K, V>.none(predicate: (Map.Entry<K, V>) -> Boolean): Boolean
fun <K, V> Map<K, V>.isNotEmpty(): Boolean
fun <K, V> Map<K, V>.getValue(key: K): V
fun <K, V> Map<K, V>.getOrElse(key: K, defaultValue: () -> V): V
fun <K, V> Map<K, V>.getOrDefault(key: K, defaultValue: V): V
fun <K, V> MutableMap<K, V>.getOrPut(key: K, defaultValue: () -> V): V
fun <K, V> MutableMap<K, V>.computeIfAbsent(key: K, mappingFunction: (K) -> V): V
fun <K, V> Map<K, V>.toMap(): Map<K, V>
fun <K, V> Map<K, V>.toMutableMap(): MutableMap<K, V>
fun <K, V> Map<K, V>.toList(): List<Pair<K, V>>
fun <K, V> Map<K, V>.asSequence(): Sequence<Map.Entry<K, V>>
fun <K, V> Map<K, V>.plus(map: Map<K, V>): Map<K, V>
fun <K, V> Map<K, V>?.orEmpty(): Map<K, V>
fun <K, V> Iterable<Pair<K, V>>.toMap(): Map<K, V>

fun <T> List<T>.component1(): T
fun <T> List<T>.component2(): T
fun <T> List<T>.component3(): T
fun <T> List<T>.getOrNull(index: Int): T?
fun <T> List<T>.getOrElse(index: Int, defaultValue: (Int) -> T): T
fun <T> List<T>.dropLast(n: Int): List<T>
fun <T> List<T>.takeLast(n: Int): List<T>
fun <T> List<T>.asReversed(): List<T>
fun <T> List<T>.removeLast(): T
fun <T> List<T>.removeFirst(): T
fun <T> Collection<T>.isNotEmpty(): Boolean
fun <T> Collection<T>?.isNullOrEmpty(): Boolean
fun <T> List<T>?.orEmpty(): List<T>
fun <T> Collection<T>?.orEmpty(): Collection<T>
fun <T> Collection<T>.toTypedArray(): Array<T>
fun <T> MutableCollection<T>.plusAssign(element: T): Unit
fun <T> Set<T>.plus(element: T): Set<T>
fun <T> Set<T>.plus(elements: Iterable<T>): Set<T>
fun <T> Set<T>.plus(elements: Array<T>): Set<T>
fun <T> Set<T>.minus(element: T): Set<T>
fun <T> Set<T>.minus(elements: Iterable<T>): Set<T>
fun <T> Set<T>.intersect(other: Iterable<T>): Set<T>
fun <T> Set<T>.subtract(other: Iterable<T>): Set<T>
fun <T> Collection<T>.plus(elements: Array<T>): List<T>
fun <K, V> Map<K, V>.plus(pair: Pair<K, V>): Map<K, V>
fun <T> Set<T>?.orEmpty(): Set<T>
fun <T> Set<T>.union(other: Iterable<T>): Set<T>
fun <T> Iterable<T>.toSortedSet(): TreeSet<T>
fun <T> Array<T>.asList(): List<T>
fun <T> Array<T>.isNotEmpty(): Boolean
fun <T> Array<T>.isEmpty(): Boolean
fun <T> Sequence<T>.toHashSet(): HashSet<T>

fun CharSequence.isEmpty(): Boolean
fun CharSequence.isNotEmpty(): Boolean
fun CharSequence.isBlank(): Boolean
fun CharSequence.isNotBlank(): Boolean
fun CharSequence?.isNullOrEmpty(): Boolean
fun CharSequence?.isNullOrBlank(): Boolean
fun CharSequence.contains(other: CharSequence): Boolean
fun CharSequence.startsWith(prefix: CharSequence): Boolean
fun CharSequence.endsWith(suffix: CharSequence): Boolean
fun CharSequence.trim(): CharSequence
fun CharSequence.indexOf(string: String): Int
fun CharSequence.lastIndexOf(string: String): Int
fun CharSequence.first(): Char
fun CharSequence.last(): Char
fun CharSequence.lines(): List<String>
fun CharSequence.split(vararg delimiters: String, ignoreCase: Boolean = false, limit: Int = 0): List<String>
fun CharSequence.split(vararg delimiters: Char, ignoreCase: Boolean = false, limit: Int = 0): List<String>
fun CharSequence.any(predicate: (Char) -> Boolean): Boolean
fun CharSequence.all(predicate: (Char) -> Boolean): Boolean
fun CharSequence.forEach(action: (Char) -> Unit): Unit
fun <R> CharSequence.map(transform: (Char) -> R): List<R>
fun String?.orEmpty(): String
fun String.trim(): String
fun String.trimIndent(): String
fun String.trimMargin(): String
fun String.replace(oldValue: String, newValue: String): String
fun String.substring(startIndex: Int): String
fun String.substring(startIndex: Int, endIndex: Int): String
fun String.substringBefore(delimiter: String): String
fun String.substringAfter(delimiter: String): String
fun String.substringAfterLast(delimiter: String): String
fun String.substringBeforeLast(delimiter: String): String
fun String.removePrefix(prefix: CharSequence): String
fun String.removeSuffix(suffix: CharSequence): String
fun String.lowercase(): String
fun String.uppercase(): String
fun String.toLowerCase(): String
fun String.toUpperCase(): String
fun String.capitalize(): String
fun String.decapitalize(): String
fun String.repeat(n: Int): String
fun String.toInt(): Int
fun String.format(vararg args: Any?): String
fun String.drop(n: Int): String
fun String.take(n: Int): String
fun String.dropLast(n: Int): String
fun String.padStart(length: Int): String
fun String.toCharArray(): CharArray
fun String.toByteArray(): ByteArray
