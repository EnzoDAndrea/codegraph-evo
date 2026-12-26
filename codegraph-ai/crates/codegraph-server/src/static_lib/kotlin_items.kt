fun <T, R> @IT@<T>.map(transform: (T) -> R): @OUT@<R>
fun <T, R> @IT@<T>.mapNotNull(transform: (T) -> R?): @OUT@<R>
fun <T, R> @IT@<T>.mapIndexed(transform: (Int, T) -> R): @OUT@<R>
fun <T, R> @IT@<T>.flatMap(transform: (T) -> Iterable<R>): @OUT@<R>
fun <T> @IT@<T>.filter(predicate: (T) -> Boolean): @OUT@<T>
fun <T> @IT@<T>.filterNot(predicate: (T) -> Boolean): @OUT@<T>
fun <T> @IT@<T>.filterIndexed(predicate: (Int, T) -> Boolean): @OUT@<T>
fun <T> @IT@<T?>.filterNotNull(): @OUT@<T>
fun <R> @IT@<*>.filterIsInstance(): @OUT@<R>
fun <R> @IT@<*>.filterIsInstance(klass: Class<R>): @OUT@<R>
fun <T> @IT@<T>.forEach(action: (T) -> Unit): Unit
fun <T> @IT@<T>.forEachIndexed(action: (Int, T) -> Unit): Unit
fun <T> @IT@<T>.onEach(action: (T) -> Unit): @OUT@<T>
fun <T> @IT@<T>.onEachIndexed(action: (Int, T) -> Unit): @OUT@<T>
fun <T> @IT@<T>.any(): Boolean
fun <T> @IT@<T>.any(predicate: (T) -> Boolean): Boolean
fun <T> @IT@<T>.all(predicate: (T) -> Boolean): Boolean
fun <T> @IT@<T>.none(): Boolean
fun <T> @IT@<T>.none(predicate: (T) -> Boolean): Boolean
fun <T> @IT@<T>.count(): Int
fun <T> @IT@<T>.count(predicate: (T) -> Boolean): Int
fun <T> @IT@<T>.first(): T
fun <T> @IT@<T>.first(predicate: (T) -> Boolean): T
fun <T> @IT@<T>.firstOrNull(): T?
fun <T> @IT@<T>.firstOrNull(predicate: (T) -> Boolean): T?
fun <T, R> @IT@<T>.firstNotNullOf(transform: (T) -> R?): R
fun <T, R> @IT@<T>.firstNotNullOfOrNull(transform: (T) -> R?): R?
fun <T> @IT@<T>.last(): T
fun <T> @IT@<T>.last(predicate: (T) -> Boolean): T
fun <T> @IT@<T>.lastOrNull(): T?
fun <T> @IT@<T>.lastOrNull(predicate: (T) -> Boolean): T?
fun <T> @IT@<T>.single(): T
fun <T> @IT@<T>.single(predicate: (T) -> Boolean): T
fun <T> @IT@<T>.singleOrNull(): T?
fun <T> @IT@<T>.singleOrNull(predicate: (T) -> Boolean): T?
fun <T> @IT@<T>.find(predicate: (T) -> Boolean): T?
fun <T> @IT@<T>.findLast(predicate: (T) -> Boolean): T?
fun <T> @IT@<T>.elementAt(index: Int): T
fun <T, R> @IT@<T>.sumOf(selector: (T) -> R): R
fun <T, R> @IT@<T>.maxOf(selector: (T) -> R): R
fun <T, R> @IT@<T>.minOf(selector: (T) -> R): R
fun <T, R> @IT@<T>.maxByOrNull(selector: (T) -> R): T?
fun <T, R> @IT@<T>.minByOrNull(selector: (T) -> R): T?
fun <T, R> @IT@<T>.maxBy(selector: (T) -> R): T
fun <T, R> @IT@<T>.minBy(selector: (T) -> R): T
fun <T, R> @IT@<T>.fold(initial: R, operation: (R, T) -> R): R
fun <T, R> @IT@<T>.foldIndexed(initial: R, operation: (Int, R, T) -> R): R
fun <T> @IT@<T>.reduce(operation: (T, T) -> T): T
fun <T, R> @IT@<T>.sortedBy(selector: (T) -> R?): @OUT@<T>
fun <T, R> @IT@<T>.sortedByDescending(selector: (T) -> R?): @OUT@<T>
fun <T> @IT@<T>.sortedWith(comparator: Comparator<T>): @OUT@<T>
fun <T> @IT@<T>.sorted(): @OUT@<T>
fun <T> @IT@<T>.sortedDescending(): @OUT@<T>
fun <T> @IT@<T>.reversed(): List<T>
fun <T> @IT@<T>.distinct(): @OUT@<T>
fun <T, R> @IT@<T>.distinctBy(selector: (T) -> R): @OUT@<T>
fun <T> @IT@<T>.take(n: Int): @OUT@<T>
fun <T> @IT@<T>.drop(n: Int): @OUT@<T>
fun <T> @IT@<T>.takeWhile(predicate: (T) -> Boolean): @OUT@<T>
fun <T> @IT@<T>.dropWhile(predicate: (T) -> Boolean): @OUT@<T>
fun <T> @IT@<T>.withIndex(): Iterable<IndexedValue<T>>
fun <T, R> @IT@<T>.zip(other: Iterable<R>): @OUT@<Pair<T, R>>
fun <T, K> @IT@<T>.groupBy(keySelector: (T) -> K): Map<K, List<T>>
fun <T, K, V> @IT@<T>.groupBy(keySelector: (T) -> K, valueTransform: (T) -> V): Map<K, List<V>>
fun <T, K, V> @IT@<T>.associate(transform: (T) -> Pair<K, V>): Map<K, V>
fun <T, K> @IT@<T>.associateBy(keySelector: (T) -> K): Map<K, T>
fun <T, K, V> @IT@<T>.associateBy(keySelector: (T) -> K, valueTransform: (T) -> V): Map<K, V>
fun <T, V> @IT@<T>.associateWith(valueSelector: (T) -> V): Map<T, V>
fun <T> @IT@<T>.partition(predicate: (T) -> Boolean): Pair<List<T>, List<T>>
fun <T> @IT@<T>.toList(): List<T>
fun <T> @IT@<T>.toMutableList(): MutableList<T>
fun <T> @IT@<T>.toSet(): Set<T>
fun <T> @IT@<T>.toMutableSet(): MutableSet<T>
fun <T> @IT@<T>.asSequence(): Sequence<T>
fun <T> @IT@<T>.asIterable(): Iterable<T>
fun <T> @IT@<T>.plus(element: T): @OUT@<T>
fun <T> @IT@<T>.plus(elements: Iterable<T>): @OUT@<T>
fun <T> @IT@<T>.minus(element: T): @OUT@<T>
fun <T> @IT@<T>.minus(elements: Iterable<T>): @OUT@<T>
fun <T> @IT@<T>.contains(element: T): Boolean
fun <T> @IT@<T>.indexOf(element: T): Int
fun <T> @IT@<T>.indexOfFirst(predicate: (T) -> Boolean): Int
fun <T> @IT@<T>.joinToString(separator: CharSequence = "", prefix: CharSequence = "", postfix: CharSequence = "", limit: Int = 0, truncated: CharSequence = "", transform: ((T) -> CharSequence)? = null): String
fun <T, C> @IT@<T>.toCollection(destination: C): C
fun <T, R, C> @IT@<T>.mapTo(destination: C, transform: (T) -> R): C
fun <T, C> @IT@<T>.filterTo(destination: C, predicate: (T) -> Boolean): C
fun <T, R> @IT@<@IT@<T>>.flatten(): @OUT@<T>
