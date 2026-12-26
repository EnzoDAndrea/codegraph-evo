// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! what the member functions and functions of the C++
//! standard library, Qt and gRPC return, for the types an argument of an overloaded repository function is most often made of.
//! Only results the library documents; anything else is unknown and the call stays as open as before.

const TEXT: &str = "std::string";
const QTEXT: &str = "QString";

/// `QVariantMap` -> `QMap<QString,QVariant>`
pub(crate) fn alias(name: &str) -> Option<&'static str> {
    Some(match name.trim_start_matches("::") {
        "QVariantMap" => "QMap<QString,QVariant>",
        "QVariantHash" => "QHash<QString,QVariant>",
        "QVariantList" => "QList<QVariant>",
        "QStringList" => "QList<QString>",
        "QByteArrayList" => "QList<QByteArray>",
        "std::filesystem::path::string_type" => TEXT,
        _ => return None,
    })
}

/// A class of the libraries this table knows, by its written name.
pub(crate) fn known(name: &str) -> bool {
    let name = name.trim_start_matches("::");
    matches!(name, "std::string" | "std::string_view" | "std::filesystem::path" | "grpc::Status" | "QString" | "QByteArray" | "QVariant" | "QUrl" | "QFileInfo"
        | "QDir" | "QDateTime" | "QDate" | "QJsonValue" | "QJsonObject" | "QJsonArray" | "QJsonDocument" | "QStringList" | "QVariantMap" | "QVariantList" | "QVariantHash"
        | "QUuid" | "QFile" | "QSettings" | "QLocale" | "QRegularExpressionMatch" | "QStringView" | "QChar")
}

/// The written result of `x.member(…)` with `n` arguments, `x` of the library class `class`.
pub(crate) fn member(class: &str, member: &str, n: usize) -> Option<&'static str> {
    Some(match (class.trim_start_matches("::"), member, n) {
        ("std::string", "substr", 0..=2) => TEXT,
        ("std::string" | "std::string_view", "size" | "length" | "find" | "rfind" | "find_first_of" | "find_last_of" | "find_first_not_of" | "find_last_not_of", _) => "size_t",
        ("std::string" | "std::string_view", "empty" | "starts_with" | "ends_with" | "contains", _) => "bool",
        ("std::string", "c_str", 0) | ("std::string_view", "data", 0) => "const char*",
        ("std::string_view", "substr", 0..=2) => "std::string_view",
        ("std::filesystem::path", "string" | "generic_string", 0) => TEXT,
        ("std::filesystem::path", "filename" | "extension" | "stem" | "parent_path" | "root_path" | "relative_path" | "lexically_normal", 0)
        | ("std::filesystem::path", "lexically_relative" | "lexically_proximate", 1) => "std::filesystem::path",
        ("std::filesystem::path", "empty" | "is_absolute" | "is_relative" | "has_extension" | "has_filename" | "has_parent_path", 0) => "bool",
        ("grpc::Status", "ok", 0) => "bool",
        ("grpc::Status", "error_message" | "error_details", 0) => TEXT,
        ("grpc::Status", "error_code", 0) => "grpc::StatusCode",
        ("QString" | "QStringView" | "QByteArray", "toStdString", 0) => TEXT,
        ("QString" | "QStringView", "toUtf8" | "toLatin1" | "toLocal8Bit", 0) => "QByteArray",
        ("QString", "trimmed" | "simplified" | "toLower" | "toUpper" | "toCaseFolded" | "toHtmlEscaped", 0)
        | ("QString", "arg", _) | ("QString", "mid" | "left" | "right" | "chopped" | "section" | "sliced" | "first" | "last" | "repeated" | "leftJustified" | "rightJustified", _)
        | ("QString", "replace" | "append" | "prepend" | "remove" | "insert", _) => QTEXT,
        ("QString", "split", _) => "QStringList",
        ("QString" | "QByteArray" | "QStringView", "isEmpty" | "isNull" | "startsWith" | "endsWith" | "contains", _) => "bool",
        ("QString" | "QVariant" | "QJsonValue", "toInt", _) => "int",
        ("QString" | "QVariant" | "QJsonValue", "toDouble", _) => "double",
        ("QVariant" | "QJsonValue", "toBool", _) => "bool",
        ("QByteArray", "toHex" | "toBase64" | "trimmed" | "simplified" | "toLower" | "toUpper" | "mid" | "left" | "right" | "chopped", _) => "QByteArray",
        ("QByteArray", "constData", 0) => "const char*",
        ("QVariant" | "QJsonValue" | "QUuid" | "QChar", "toString", _) => QTEXT,
        ("QVariant", "toByteArray", 0) => "QByteArray",
        ("QVariant", "toMap", 0) => "QVariantMap",
        ("QVariant", "toList", 0) => "QVariantList",
        ("QVariant", "toStringList", 0) => "QStringList",
        ("QVariant", "toUrl", 0) => "QUrl",
        ("QVariant", "toDateTime", 0) => "QDateTime",
        ("QUrl", "toString" | "toLocalFile" | "path" | "host" | "fileName" | "scheme" | "query" | "fragment" | "toDisplayString", _) => QTEXT,
        ("QUrl", "toEncoded", _) => "QByteArray",
        ("QFileInfo", "fileName" | "filePath" | "absoluteFilePath" | "canonicalFilePath" | "absolutePath" | "path" | "baseName" | "completeBaseName" | "suffix"
            | "completeSuffix", 0) => QTEXT,
        ("QFileInfo", "exists" | "isDir" | "isFile", 0) => "bool",
        ("QFile", "fileName" | "errorString", 0) => QTEXT,
        ("QFile", "readAll", 0) => "QByteArray",
        ("QDir", "filePath" | "absoluteFilePath" | "relativeFilePath", 1) | ("QDir", "path" | "absolutePath" | "canonicalPath" | "dirName", 0) => QTEXT,
        ("QDateTime" | "QDate" | "QLocale", "toString", _) => QTEXT,
        ("QJsonValue", "toObject", _) => "QJsonObject",
        ("QJsonValue", "toArray", _) => "QJsonArray",
        ("QJsonObject", "value", 1) | ("QJsonArray", "at", 1) => "QJsonValue",
        ("QJsonObject" | "QJsonArray" | "QStringList" | "QVariantMap" | "QVariantList", "isEmpty", 0) => "bool",
        ("QJsonObject", "keys", 0) => "QStringList",
        ("QJsonObject", "toVariantMap", 0) => "QVariantMap",
        ("QJsonDocument", "object", 0) => "QJsonObject",
        ("QJsonDocument", "array", 0) => "QJsonArray",
        ("QJsonDocument", "toJson", _) => "QByteArray",
        ("QStringList", "join", 1) => QTEXT,
        ("QSettings", "value", _) => "QVariant",
        ("QRegularExpressionMatch", "captured", _) => QTEXT,
        _ => return None,
    })
}

/// The written result of a function (or function-like macro) of the libraries, by its written name.
pub(crate) fn function(name: &str) -> Option<&'static str> {
    Some(match name.trim_start_matches("::") {
        "QStringLiteral" | "QObject::tr" | "QCoreApplication::translate" | "QString::fromStdString" | "QString::fromUtf8" | "QString::fromLatin1"
        | "QString::fromLocal8Bit" | "QString::number" | "QDir::homePath" | "QDir::tempPath" | "QDir::toNativeSeparators" | "QDir::cleanPath"
        | "QStandardPaths::writableLocation" => QTEXT,
        "QByteArray::fromStdString" | "QByteArray::fromHex" | "QByteArray::fromBase64" | "QByteArray::number" => "QByteArray",
        "std::back_inserter" => "std::back_insert_iterator<>",
        "std::front_inserter" => "std::front_insert_iterator<>",
        "std::inserter" => "std::insert_iterator<>",
        "getenv" | "std::getenv" | "strerror" | "std::strerror" => "const char*",
        "strlen" | "std::strlen" => "size_t",
        "std::locale::classic" => "std::locale",
        "QUrl::fromLocalFile" | "QUrl::fromUserInput" => "QUrl",
        "QJsonDocument::fromJson" => "QJsonDocument",
        "QDateTime::currentDateTime" | "QDateTime::currentDateTimeUtc" | "QDateTime::fromMSecsSinceEpoch" => "QDateTime",
        _ => return None,
    })
}

/// an object the C library declares for every program.
pub(crate) fn object(name: &str) -> Option<&'static str> {
    matches!(name, "stdin" | "stdout" | "stderr").then_some("FILE*")
}

/// a field of `struct tm`.
pub(crate) fn field(class: &str, name: &str) -> Option<&'static str> {
    (matches!(class.trim_start_matches("::"), "tm" | "std::tm")
        && matches!(name, "tm_sec" | "tm_min" | "tm_hour" | "tm_mday" | "tm_mon" | "tm_year" | "tm_wday" | "tm_yday" | "tm_isdst")).then_some("int")
}

/// a type (as compared: no qualifier, no `const`) whose conversions the language and the standard
/// library fix: a number, a text, a stream, a container; also a pointer to one, an array `T[]`.
pub(crate) fn settled(t: &str) -> bool {
    let bare = t.trim_end_matches("[]").trim_end_matches(['*', ' ']);
    if let Some((base, _)) = bare.split_once('<') {
        return matches!(base, "vector" | "array" | "deque" | "list" | "set" | "map" | "unordered_map" | "unordered_set" | "multimap" | "multiset" | "initializer_list"
            | "span" | "back_insert_iterator" | "front_insert_iterator" | "insert_iterator" | "basic_string" | "basic_string_view");
    }
    matches!(bare, "bool" | "char" | "wchar_t" | "char8_t" | "char16_t" | "char32_t" | "short" | "int" | "long" | "float" | "double" | "longdouble" | "long double" | "unsigned" | "unsignedint" | "unsignedlong"
        | "unsignedlonglong" | "longlong" | "unsigned int" | "unsigned long" | "unsigned long long" | "long long" | "signedchar" | "unsignedchar" | "unsignedshort" | "size_t" | "int8_t" | "int16_t" | "int32_t"
        | "int64_t" | "uint8_t" | "uint16_t" | "uint32_t" | "uint64_t" | "ptrdiff_t" | "string" | "string_view" | "wstring" | "path" | "locale" | "ostream" | "istream" | "FILE")
        || bare == "void" && t.ends_with('*')
}

/// A number or a character: each converts to any other.
pub(crate) fn numeric(t: &str) -> bool {
    settled(t) && !t.contains('<') && !t.ends_with(['*', ']']) && !matches!(t, "string" | "string_view" | "wstring" | "path" | "locale" | "ostream" | "istream" | "FILE")
}

/// Two library types with no implicit conversion either way: a Qt string and a standard one.
pub(crate) fn apart(a: &str, b: &str) -> bool {
    let standard = |t: &str| matches!(t, "string" | "string_view");
    let qt = |t: &str| matches!(t, "QString" | "QStringList" | "QVariantMap" | "QVariantList" | "QUrl");
    standard(a) && qt(b) || qt(a) && standard(b)
}
