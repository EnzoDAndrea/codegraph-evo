package java.x

interface Type { val typeName: String }
interface AnnotatedElement
interface GenericDeclaration : AnnotatedElement
class Class<T> : Type, GenericDeclaration, AnnotatedElement, Serializable { val name: String; val simpleName: String; fun getName(): String; fun getSimpleName(): String }
interface ParameterizedType : Type { val rawType: Type; val ownerType: Type?; val actualTypeArguments: Array<Type> }
interface GenericArrayType : Type { val genericComponentType: Type }
interface WildcardType : Type { val upperBounds: Array<Type>; val lowerBounds: Array<Type> }
interface ModelWildcardType : TypeMirror { val extendsBound: TypeMirror?; val superBound: TypeMirror?; fun getExtendsBound(): TypeMirror?; fun getSuperBound(): TypeMirror? }
interface TypeVariable<D> : Type, AnnotatedElement { val name: String; val bounds: Array<Type> }
interface ModelTypeVariable : ReferenceType { val upperBound: TypeMirror; val lowerBound: TypeMirror; fun asElement(): Element }
interface AnnotatedConstruct
interface TypeMirror : AnnotatedConstruct
interface PrimitiveType : TypeMirror
interface ReferenceType : TypeMirror
interface NullType : ReferenceType
interface ArrayType : ReferenceType { val componentType: TypeMirror }
interface DeclaredType : ReferenceType { val typeArguments: List<TypeMirror>; val enclosingType: TypeMirror; fun asElement(): Element }
interface ErrorType : DeclaredType
interface NoType : TypeMirror
interface Element : AnnotatedConstruct { fun asType(): TypeMirror; val simpleName: Name; val enclosedElements: List<Element>; val enclosingElement: Element }
interface QualifiedNameable : Element
interface Parameterizable : Element
interface TypeElement : QualifiedNameable, Parameterizable { val qualifiedName: Name; val superclass: TypeMirror; val interfaces: List<TypeMirror>; val typeParameters: List<TypeParameterElement> }
interface PackageElement : QualifiedNameable
interface ExecutableElement : Parameterizable { val returnType: TypeMirror; val parameters: List<VariableElement>; val thrownTypes: List<TypeMirror>; val typeParameters: List<TypeParameterElement> }
interface VariableElement : Element
interface TypeParameterElement : Element { val bounds: List<TypeMirror>; val genericElement: Element }
interface Name : CharSequence
val File.extension: String
val File.nameWithoutExtension: String
fun File.inputStream(): FileInputStream
fun File.readText(charset: Any? = null): String
fun File.readBytes(): ByteArray
fun File.readLines(charset: Any? = null): List<String>
fun File.bufferedReader(charset: Any? = null, bufferSize: Int = 0): BufferedReader
fun File.reader(charset: Any? = null): InputStreamReader
fun File.resolve(relative: String): File
fun File.resolve(relative: File): File
fun InputStream.bufferedReader(charset: Any? = null): BufferedReader
fun InputStream.reader(charset: Any? = null): InputStreamReader
fun InputStream.readBytes(): ByteArray
fun Reader.readText(): String
fun Reader.readLines(): List<String>
class Optional<T> { fun get(): T; fun isPresent(): Boolean; fun orElse(other: T?): T?; fun orElseThrow(): T; fun <R> map(f: (T) -> R): Optional<R>; fun <R> flatMap(f: (T) -> Optional<R>): Optional<R>; fun filter(f: (T) -> Boolean): Optional<T>; fun ifPresent(f: (T) -> Unit): Unit }
class AtomicReference<T> : Serializable { fun get(): T; fun set(v: T): Unit; fun getAndSet(v: T): T }
class ThreadLocal<T> { fun get(): T; fun set(v: T): Unit }
interface Comparator<T>
interface AutoCloseable { fun close(): Unit }
interface Closeable : AutoCloseable
interface Flushable { fun flush(): Unit }
interface Appendable { fun append(csq: CharSequence?): Appendable }
interface Serializable
interface Cloneable
interface Runnable { fun run(): Unit }
interface Callable<T> { fun call(): T }
fun <T, R> T.use(block: (T) -> R): R
interface Path { val fileName: Path; val parent: Path?; val root: Path?; fun getFileName(): Path; fun getParent(): Path?; fun resolve(other: String): Path; fun resolve(other: Path): Path; fun toFile(): File; fun toAbsolutePath(): Path; fun normalize(): Path; fun relativize(other: Path): Path }
class File : Comparable<File>, Serializable { val name: String; val path: String; val parent: String?; val parentFile: File?; val absolutePath: String; val absoluteFile: File; val canonicalPath: String; val canonicalFile: File; val isFile: Boolean; val isDirectory: Boolean; fun getName(): String; fun getPath(): String; fun getAbsolutePath(): String; fun exists(): Boolean; fun length(): Long; fun toPath(): Path; fun delete(): Boolean; fun mkdir(): Boolean; fun mkdirs(): Boolean; fun createNewFile(): Boolean; fun listFiles(): Array<File>?; fun list(): Array<String>? }
open class InputStream : Closeable { fun read(): Int; fun read(b: ByteArray): Int; fun readAllBytes(): ByteArray; fun available(): Int }
open class FileInputStream : InputStream
open class Reader : Closeable { fun read(): Int }
open class InputStreamReader : Reader
open class BufferedReader : Reader { fun readLine(): String? }
interface Types { fun getPrimitiveType(kind: Any): PrimitiveType; fun getNoType(kind: Any): NoType; fun getNullType(): NullType; fun getArrayType(componentType: TypeMirror): ArrayType; fun getDeclaredType(typeElem: TypeElement, vararg typeArgs: TypeMirror): DeclaredType; fun getWildcardType(extendsBound: TypeMirror?, superBound: TypeMirror?): ModelWildcardType; fun asElement(t: TypeMirror): Element; fun erasure(t: TypeMirror): TypeMirror; fun asMemberOf(containing: DeclaredType, element: Element): TypeMirror; fun directSupertypes(t: TypeMirror): List<TypeMirror> }
interface Elements { fun getTypeElement(name: CharSequence): TypeElement; fun getPackageElement(name: CharSequence): PackageElement; fun getPackageOf(type: Element): PackageElement; fun getAllMembers(type: TypeElement): List<Element> }
interface Filer { fun createSourceFile(name: CharSequence, vararg originatingElements: Element): Any; fun createClassFile(name: CharSequence, vararg originatingElements: Element): Any; fun createResource(location: Any, moduleAndPkg: CharSequence, relativeName: CharSequence, vararg originatingElements: Element): Any; fun getResource(location: Any, moduleAndPkg: CharSequence, relativeName: CharSequence): Any }
open class SimpleTypeVisitor8<R, P> { open fun visit(t: TypeMirror): R; open fun visit(t: TypeMirror, p: P): R; open fun visitPrimitive(t: PrimitiveType, p: P): R; open fun visitNull(t: NullType, p: P): R; open fun visitArray(t: ArrayType, p: P): R; open fun visitDeclared(t: DeclaredType, p: P): R; open fun visitError(t: ErrorType, p: P): R; open fun visitTypeVariable(t: ModelTypeVariable, p: P): R; open fun visitWildcard(t: ModelWildcardType, p: P): R; open fun visitExecutable(t: ExecutableType, p: P): R; open fun visitNoType(t: NoType, p: P): R; open fun visitIntersection(t: IntersectionType, p: P): R; open fun visitUnion(t: UnionType, p: P): R; open fun visitUnknown(t: TypeMirror, p: P): R; open fun defaultAction(e: TypeMirror, p: P): R }
interface ExecutableType : TypeMirror { val returnType: TypeMirror; val parameterTypes: List<TypeMirror>; val thrownTypes: List<TypeMirror>; val receiverType: TypeMirror }
interface IntersectionType : TypeMirror
interface UnionType : TypeMirror
interface AnnotationMirror { val annotationType: DeclaredType }
interface AnnotationValue { val value: Any }
open class SimpleAnnotationValueVisitor8<R, P> { open fun visit(av: AnnotationValue): R; open fun visit(av: AnnotationValue, p: P): R; open fun visitBoolean(b: Boolean, p: P): R; open fun visitByte(b: Byte, p: P): R; open fun visitChar(c: Char, p: P): R; open fun visitDouble(d: Double, p: P): R; open fun visitFloat(f: Float, p: P): R; open fun visitInt(i: Int, p: P): R; open fun visitLong(i: Long, p: P): R; open fun visitShort(s: Short, p: P): R; open fun visitString(s: String, p: P): R; open fun visitType(t: TypeMirror, p: P): R; open fun visitEnumConstant(c: VariableElement, p: P): R; open fun visitAnnotation(a: AnnotationMirror, p: P): R; open fun visitArray(vals: List<AnnotationValue>, p: P): R; open fun visitUnknown(av: AnnotationValue, p: P): R; open fun defaultAction(o: Any, p: P): R }
