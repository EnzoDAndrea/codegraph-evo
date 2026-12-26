// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! the names `from m import *` brings from each module of the Python standard library (its `__all__`, else
//! its names without `_`), read from the interpreter (Python 3.14). A module that is not in the list is not known.

pub(super) const MODULES: &[(&str, &str)] = &[
    ("abc", "\
     ABC ABCMeta abstractclassmethod abstractmethod abstractproperty abstractstaticmethod get_cache_token \
     update_abstractmethods"),
    ("annotationlib", "\
     Format ForwardRef annotations_to_string call_annotate_function call_evaluate_function \
     get_annotate_from_class_namespace get_annotations type_repr"),
    ("argparse", "\
     Action ArgumentDefaultsHelpFormatter ArgumentError ArgumentParser ArgumentTypeError BooleanOptionalAction \
     FileType HelpFormatter MetavarTypeHelpFormatter Namespace ONE_OR_MORE OPTIONAL PARSER REMAINDER \
     RawDescriptionHelpFormatter RawTextHelpFormatter SUPPRESS ZERO_OR_MORE"),
    ("array", "\
     ArrayType array typecodes"),
    ("ast", "\
     AST Add And AnnAssign Assert Assign AsyncFor AsyncFunctionDef AsyncWith Attribute AugAssign AugLoad AugStore \
     Await BinOp BitAnd BitOr BitXor BoolOp Break Call ClassDef Compare Constant Continue Del Delete Dict DictComp \
     Div Eq ExceptHandler Expr Expression ExtSlice FloorDiv For FormattedValue FunctionDef FunctionType GeneratorExp \
     Global Gt GtE If IfExp Import ImportFrom In Index Interactive Interpolation Invert Is IsNot JoinedStr LShift \
     Lambda List ListComp Load Lt LtE MatMult Match MatchAs MatchClass MatchMapping MatchOr MatchSequence \
     MatchSingleton MatchStar MatchValue Mod Module Mult Name NamedExpr NodeTransformer NodeVisitor Nonlocal Not \
     NotEq NotIn Or Param ParamSpec Pass Pow PyCF_ALLOW_TOP_LEVEL_AWAIT PyCF_ONLY_AST PyCF_OPTIMIZED_AST \
     PyCF_TYPE_COMMENTS RShift Raise Return Set SetComp Slice Starred Store Sub Subscript Suite TemplateStr Try \
     TryStar Tuple TypeAlias TypeIgnore TypeVar TypeVarTuple UAdd USub UnaryOp While With Yield YieldFrom alias arg \
     arguments boolop cmpop compare comprehension copy_location dump excepthandler expr expr_context \
     fix_missing_locations get_docstring get_source_segment increment_lineno iter_child_nodes iter_fields keyword \
     literal_eval main match_case mod operator parse pattern slice stmt type_ignore type_param unaryop unparse walk \
     withitem"),
    ("asyncio", "\
     ALL_COMPLETED AbstractEventLoop AbstractServer Barrier BaseEventLoop BaseProtocol BaseTransport \
     BoundedSemaphore BrokenBarrierError BufferedProtocol CancelledError Condition DatagramProtocol \
     DatagramTransport Event EventLoop FIRST_COMPLETED FIRST_EXCEPTION FrameCallGraphEntry Future FutureCallGraph \
     Handle IncompleteReadError InvalidStateError LifoQueue LimitOverrunError Lock PriorityQueue Protocol Queue \
     QueueEmpty QueueFull QueueShutDown ReadTransport Runner SelectorEventLoop Semaphore SendfileNotAvailableError \
     Server StreamReader StreamReaderProtocol StreamWriter SubprocessProtocol SubprocessTransport Task TaskGroup \
     Timeout TimeoutError TimerHandle Transport WriteTransport _enter_task _get_running_loop _leave_task \
     _register_task _set_running_loop _unregister_task all_tasks as_completed capture_call_graph \
     create_eager_task_factory create_subprocess_exec create_subprocess_shell create_task current_task \
     eager_task_factory ensure_future format_call_graph future_add_to_awaited_by future_discard_from_awaited_by \
     gather get_event_loop get_event_loop_policy get_running_loop iscoroutine iscoroutinefunction isfuture \
     new_event_loop open_connection open_unix_connection print_call_graph run run_coroutine_threadsafe \
     set_event_loop set_event_loop_policy shield sleep start_server start_unix_server timeout timeout_at to_thread \
     wait wait_for wrap_future"),
    ("asyncio.base_events", "\
     BaseEventLoop Server"),
    ("asyncio.base_futures", "\
    "),
    ("asyncio.base_subprocess", "\
     BaseSubprocessTransport ReadSubprocessPipeProto WriteSubprocessPipeProto collections logger os protocols signal \
     subprocess sys transports warnings"),
    ("asyncio.base_tasks", "\
     base_futures coroutines linecache reprlib traceback"),
    ("asyncio.constants", "\
     ACCEPT_RETRY_DELAY DEBUG_STACK_DEPTH FLOW_CONTROL_HIGH_WATER_SSL_READ FLOW_CONTROL_HIGH_WATER_SSL_WRITE \
     LOG_THRESHOLD_FOR_CONNLOST_WRITES SENDFILE_FALLBACK_READBUFFER_SIZE SSL_HANDSHAKE_TIMEOUT SSL_SHUTDOWN_TIMEOUT \
     THREAD_JOIN_TIMEOUT enum"),
    ("asyncio.coroutines", "\
     iscoroutine iscoroutinefunction"),
    ("asyncio.events", "\
     AbstractEventLoop AbstractServer Handle TimerHandle _get_running_loop _set_running_loop get_event_loop \
     get_event_loop_policy get_running_loop new_event_loop set_event_loop set_event_loop_policy"),
    ("asyncio.exceptions", "\
     BrokenBarrierError CancelledError IncompleteReadError InvalidStateError LimitOverrunError \
     SendfileNotAvailableError TimeoutError"),
    ("asyncio.format_helpers", "\
     constants extract_stack functools inspect reprlib sys traceback"),
    ("asyncio.futures", "\
     Future future_add_to_awaited_by future_discard_from_awaited_by isfuture wrap_future"),
    ("asyncio.graph", "\
     FrameCallGraphEntry FutureCallGraph capture_call_graph format_call_graph print_call_graph"),
    ("asyncio.locks", "\
     Barrier BoundedSemaphore Condition Event Lock Semaphore"),
    ("asyncio.log", "\
     logger logging"),
    ("asyncio.mixins", "\
     events threading"),
    ("asyncio.proactor_events", "\
     BaseProactorEventLoop"),
    ("asyncio.protocols", "\
     BaseProtocol BufferedProtocol DatagramProtocol Protocol SubprocessProtocol"),
    ("asyncio.queues", "\
     LifoQueue PriorityQueue Queue QueueEmpty QueueFull QueueShutDown"),
    ("asyncio.runners", "\
     Runner run"),
    ("asyncio.selector_events", "\
     BaseSelectorEventLoop"),
    ("asyncio.sslproto", "\
     AppProtocolState SSLAgainErrors SSLProtocol SSLProtocolState add_flowcontrol_defaults collections constants \
     enum exceptions logger protocols ssl transports warnings"),
    ("asyncio.staggered", "\
     staggered_race"),
    ("asyncio.streams", "\
     StreamReader StreamReaderProtocol StreamWriter open_connection open_unix_connection start_server \
     start_unix_server"),
    ("asyncio.subprocess", "\
     create_subprocess_exec create_subprocess_shell"),
    ("asyncio.taskgroups", "\
     TaskGroup"),
    ("asyncio.tasks", "\
     ALL_COMPLETED FIRST_COMPLETED FIRST_EXCEPTION Task _enter_task _leave_task _register_task _unregister_task \
     all_tasks as_completed create_eager_task_factory create_task current_task eager_task_factory ensure_future \
     gather run_coroutine_threadsafe shield sleep wait wait_for"),
    ("asyncio.threads", "\
     to_thread"),
    ("asyncio.timeouts", "\
     Timeout timeout timeout_at"),
    ("asyncio.tools", "\
     CycleFoundException Enum FrameInfo NodeType RemoteUnwinder build_async_tree build_task_table count defaultdict \
     display_awaited_by_tasks_table display_awaited_by_tasks_tree exit_with_permission_help_text get_all_awaited_by \
     namedtuple sys"),
    ("asyncio.transports", "\
     BaseTransport DatagramTransport ReadTransport SubprocessTransport Transport WriteTransport"),
    ("asyncio.trsock", "\
     TransportSocket socket"),
    ("asyncio.unix_events", "\
     EventLoop SelectorEventLoop"),
    ("atexit", "\
     register unregister"),
    ("base64", "\
     a85decode a85encode b16decode b16encode b32decode b32encode b32hexdecode b32hexencode b64decode b64encode \
     b85decode b85encode decode decodebytes encode encodebytes standard_b64decode standard_b64encode \
     urlsafe_b64decode urlsafe_b64encode z85decode z85encode"),
    ("bdb", "\
     Bdb BdbQuit Breakpoint"),
    ("binascii", "\
     Error Incomplete a2b_base64 a2b_hex a2b_qp a2b_uu b2a_base64 b2a_hex b2a_qp b2a_uu crc32 crc_hqx hexlify \
     unhexlify"),
    ("bisect", "\
     bisect bisect_left bisect_right insort insort_left insort_right"),
    ("builtins", "\
     ArithmeticError AssertionError AttributeError BaseException BaseExceptionGroup BlockingIOError BrokenPipeError \
     BufferError BytesWarning ChildProcessError ConnectionAbortedError ConnectionError ConnectionRefusedError \
     ConnectionResetError DeprecationWarning EOFError Ellipsis EncodingWarning EnvironmentError Exception \
     ExceptionGroup False FileExistsError FileNotFoundError FloatingPointError FutureWarning GeneratorExit IOError \
     ImportError ImportWarning IndentationError IndexError InterruptedError IsADirectoryError KeyError \
     KeyboardInterrupt LookupError MemoryError ModuleNotFoundError NameError None NotADirectoryError NotImplemented \
     NotImplementedError OSError OverflowError PendingDeprecationWarning PermissionError ProcessLookupError \
     PythonFinalizationError RecursionError ReferenceError ResourceWarning RuntimeError RuntimeWarning \
     StopAsyncIteration StopIteration SyntaxError SyntaxWarning SystemError SystemExit TabError TimeoutError True \
     TypeError UnboundLocalError UnicodeDecodeError UnicodeEncodeError UnicodeError UnicodeTranslateError \
     UnicodeWarning UserWarning ValueError Warning ZeroDivisionError abs aiter all anext any ascii bin bool \
     breakpoint bytearray bytes callable chr classmethod compile complex copyright credits delattr dict dir divmod \
     enumerate eval exec exit filter float format frozenset getattr globals hasattr hash help hex id input int \
     isinstance issubclass iter len license list locals map max memoryview min next object oct open ord pow print \
     property quit range repr reversed round set setattr slice sorted staticmethod str sum super tuple type vars zip"),
    ("bz2", "\
     BZ2Compressor BZ2Decompressor BZ2File compress decompress open"),
    ("cProfile", "\
     Profile run runctx"),
    ("calendar", "\
     APRIL AUGUST Calendar DECEMBER Day FEBRUARY FRIDAY HTMLCalendar IllegalMonthError IllegalWeekdayError JANUARY \
     JULY JUNE LocaleHTMLCalendar LocaleTextCalendar MARCH MAY MONDAY Month NOVEMBER OCTOBER SATURDAY SEPTEMBER \
     SUNDAY THURSDAY TUESDAY TextCalendar WEDNESDAY calendar day_abbr day_name firstweekday isleap leapdays month \
     month_abbr month_name monthcalendar monthrange prcal prmonth setfirstweekday timegm weekday weekheader"),
    ("cmath", "\
     acos acosh asin asinh atan atanh cos cosh e exp inf infj isclose isfinite isinf isnan log log10 nan nanj phase \
     pi polar rect sin sinh sqrt tan tanh tau"),
    ("cmd", "\
     Cmd"),
    ("code", "\
     InteractiveConsole InteractiveInterpreter compile_command interact"),
    ("codecs", "\
     BOM BOM32_BE BOM32_LE BOM64_BE BOM64_LE BOM_BE BOM_LE BOM_UTF16 BOM_UTF16_BE BOM_UTF16_LE BOM_UTF32 \
     BOM_UTF32_BE BOM_UTF32_LE BOM_UTF8 Codec CodecInfo EncodedFile IncrementalDecoder IncrementalEncoder \
     StreamReader StreamReaderWriter StreamRecoder StreamWriter backslashreplace_errors decode encode getdecoder \
     getencoder getincrementaldecoder getincrementalencoder getreader getwriter ignore_errors iterdecode iterencode \
     lookup lookup_error namereplace_errors open register register_error replace_errors strict_errors \
     xmlcharrefreplace_errors"),
    ("codeop", "\
     CommandCompiler Compile compile_command"),
    ("collections", "\
     ChainMap Counter OrderedDict UserDict UserList UserString defaultdict deque namedtuple"),
    ("collections.abc", "\
     AsyncGenerator AsyncIterable AsyncIterator Awaitable Buffer ByteString Callable Collection Container Coroutine \
     Generator Hashable ItemsView Iterable Iterator KeysView Mapping MappingView MutableMapping MutableSequence \
     MutableSet Reversible Sequence Set Sized ValuesView"),
    ("colorsys", "\
     hls_to_rgb hsv_to_rgb rgb_to_hls rgb_to_hsv rgb_to_yiq yiq_to_rgb"),
    ("compileall", "\
     compile_dir compile_file compile_path"),
    ("compression", "\
    "),
    ("compression.bz2", "\
     BZ2Compressor BZ2Decompressor BZ2File compress decompress open"),
    ("compression.gzip", "\
     BadGzipFile GzipFile compress decompress open"),
    ("compression.lzma", "\
     CHECK_CRC32 CHECK_CRC64 CHECK_ID_MAX CHECK_NONE CHECK_SHA256 CHECK_UNKNOWN FILTER_ARM FILTER_ARMTHUMB \
     FILTER_DELTA FILTER_IA64 FILTER_LZMA1 FILTER_LZMA2 FILTER_POWERPC FILTER_SPARC FILTER_X86 FORMAT_ALONE \
     FORMAT_AUTO FORMAT_RAW FORMAT_XZ LZMACompressor LZMADecompressor LZMAError LZMAFile MF_BT2 MF_BT3 MF_BT4 MF_HC3 \
     MF_HC4 MODE_FAST MODE_NORMAL PRESET_DEFAULT PRESET_EXTREME compress decompress is_check_supported open"),
    ("compression.zlib", "\
     DEFLATED DEF_BUF_SIZE DEF_MEM_LEVEL MAX_WBITS ZLIB_RUNTIME_VERSION ZLIB_VERSION Z_BEST_COMPRESSION Z_BEST_SPEED \
     Z_BLOCK Z_DEFAULT_COMPRESSION Z_DEFAULT_STRATEGY Z_FILTERED Z_FINISH Z_FIXED Z_FULL_FLUSH Z_HUFFMAN_ONLY \
     Z_NO_COMPRESSION Z_NO_FLUSH Z_PARTIAL_FLUSH Z_RLE Z_SYNC_FLUSH Z_TREES adler32 compress compressobj crc32 \
     decompress decompressobj error"),
    ("compression.zstd", "\
     COMPRESSION_LEVEL_DEFAULT CompressionParameter DecompressionParameter Strategy ZstdCompressor ZstdDecompressor \
     ZstdDict ZstdError ZstdFile compress decompress finalize_dict get_frame_info get_frame_size open train_dict \
     zstd_version zstd_version_info"),
    ("concurrent", "\
     futures"),
    ("concurrent.futures", "\
     ALL_COMPLETED BrokenExecutor CancelledError Executor FIRST_COMPLETED FIRST_EXCEPTION Future \
     InterpreterPoolExecutor InvalidStateError ProcessPoolExecutor ThreadPoolExecutor TimeoutError as_completed wait"),
    ("concurrent.futures.interpreter", "\
     BrokenInterpreterPool InterpreterPoolExecutor WorkerContext do_call interpreters sys traceback"),
    ("concurrent.futures.process", "\
     BrokenProcessPool EXTRA_QUEUED_CALLS ProcessPoolExecutor Queue format_exception itertools mp multiprocessing os \
     partial queue sys threading weakref"),
    ("concurrent.futures.thread", "\
     BrokenThreadPool ThreadPoolExecutor WorkerContext itertools os queue threading types weakref"),
    ("concurrent.interpreters", "\
     ExecutionFailed Interpreter InterpreterError InterpreterNotFoundError NotShareableError Queue QueueEmpty \
     QueueFull create create_queue get_current get_main is_shareable list_all"),
    ("configparser", "\
     BasicInterpolation ConfigParser ConverterMapping DEFAULTSECT DuplicateOptionError DuplicateSectionError \
     ExtendedInterpolation Interpolation InterpolationDepthError InterpolationError InterpolationMissingOptionError \
     InterpolationSyntaxError InvalidWriteError MAX_INTERPOLATION_DEPTH MissingSectionHeaderError \
     MultilineContinuationError NoOptionError NoSectionError ParsingError RawConfigParser SectionProxy \
     UNNAMED_SECTION UnnamedSectionDisabledError"),
    ("contextlib", "\
     AbstractAsyncContextManager AbstractContextManager AsyncExitStack ContextDecorator ExitStack aclosing \
     asynccontextmanager chdir closing contextmanager nullcontext redirect_stderr redirect_stdout suppress"),
    ("contextvars", "\
     Context ContextVar Token copy_context"),
    ("copy", "\
     Error copy deepcopy replace"),
    ("copyreg", "\
     add_extension clear_extension_cache constructor pickle remove_extension"),
    ("csv", "\
     Dialect DictReader DictWriter Error QUOTE_ALL QUOTE_MINIMAL QUOTE_NONE QUOTE_NONNUMERIC QUOTE_NOTNULL \
     QUOTE_STRINGS Sniffer excel excel_tab field_size_limit get_dialect list_dialects reader register_dialect \
     unix_dialect unregister_dialect writer"),
    ("ctypes", "\
     ARRAY ArgumentError Array BigEndianStructure BigEndianUnion CDLL CFUNCTYPE CField DEFAULT_MODE LibraryLoader \
     LittleEndianStructure LittleEndianUnion POINTER PYFUNCTYPE PyDLL RTLD_GLOBAL RTLD_LOCAL SIZEOF_TIME_T \
     SetPointerType Structure Union addressof alignment byref c_bool c_buffer c_byte c_char c_char_p c_double \
     c_double_complex c_float c_float_complex c_int c_int16 c_int32 c_int64 c_int8 c_long c_longdouble \
     c_longdouble_complex c_longlong c_short c_size_t c_ssize_t c_time_t c_ubyte c_uint c_uint16 c_uint32 c_uint64 \
     c_uint8 c_ulong c_ulonglong c_ushort c_void_p c_voidp c_wchar c_wchar_p cast cdll create_string_buffer \
     create_unicode_buffer get_errno memmove memoryview_at memset pointer py_object pydll pythonapi resize set_errno \
     sizeof string_at wstring_at"),
    ("ctypes.util", "\
     ctypes dllist find_library os re shutil subprocess sys tempfile test"),
    ("ctypes.wintypes", "\
     ATOM BOOL BOOLEAN BYTE CHAR COLORREF DOUBLE DWORD FILETIME FLOAT HACCEL HANDLE HBITMAP HBRUSH HCOLORSPACE HCONV \
     HCONVLIST HCURSOR HDC HDDEDATA HDESK HDROP HDWP HENHMETAFILE HFILE HFONT HGDIOBJ HGLOBAL HHOOK HICON HINSTANCE \
     HKEY HKL HLOCAL HMENU HMETAFILE HMODULE HMONITOR HPALETTE HPEN HRESULT HRGN HRSRC HSTR HSZ HTASK HWINSTA HWND \
     INT LANGID LARGE_INTEGER LCID LCTYPE LGRPID LONG LPARAM LPBOOL LPBYTE LPCOLESTR LPCOLORREF LPCSTR LPCVOID \
     LPCWSTR LPDWORD LPFILETIME LPHANDLE LPHKL LPINT LPLONG LPMSG LPOLESTR LPPOINT LPRECT LPRECTL LPSC_HANDLE LPSIZE \
     LPSIZEL LPSTR LPUINT LPVOID LPWIN32_FIND_DATAA LPWIN32_FIND_DATAW LPWORD LPWSTR MAX_PATH MSG OLESTR PBOOL \
     PBOOLEAN PBYTE PCHAR PDWORD PFILETIME PFLOAT PHANDLE PHKEY PINT PLARGE_INTEGER PLCID PLONG PMSG POINT POINTL \
     PPOINT PPOINTL PRECT PRECTL PSHORT PSIZE PSIZEL PSMALL_RECT PUINT PULARGE_INTEGER PULONG PUSHORT PWCHAR \
     PWIN32_FIND_DATAA PWIN32_FIND_DATAW PWORD RECT RECTL RGB SC_HANDLE SERVICE_STATUS_HANDLE SHORT SIZE SIZEL \
     SMALL_RECT UINT ULARGE_INTEGER ULONG USHORT VARIANT_BOOL WCHAR WIN32_FIND_DATAA WIN32_FIND_DATAW WORD WPARAM \
     ctypes tagMSG tagPOINT tagRECT tagSIZE"),
    ("curses", "\
     ALL_MOUSE_EVENTS A_ALTCHARSET A_ATTRIBUTES A_BLINK A_BOLD A_CHARTEXT A_COLOR A_DIM A_HORIZONTAL A_INVIS \
     A_ITALIC A_LEFT A_LOW A_NORMAL A_PROTECT A_REVERSE A_RIGHT A_STANDOUT A_TOP A_UNDERLINE A_VERTICAL \
     BUTTON1_CLICKED BUTTON1_DOUBLE_CLICKED BUTTON1_PRESSED BUTTON1_RELEASED BUTTON1_TRIPLE_CLICKED BUTTON2_CLICKED \
     BUTTON2_DOUBLE_CLICKED BUTTON2_PRESSED BUTTON2_RELEASED BUTTON2_TRIPLE_CLICKED BUTTON3_CLICKED \
     BUTTON3_DOUBLE_CLICKED BUTTON3_PRESSED BUTTON3_RELEASED BUTTON3_TRIPLE_CLICKED BUTTON4_CLICKED \
     BUTTON4_DOUBLE_CLICKED BUTTON4_PRESSED BUTTON4_RELEASED BUTTON4_TRIPLE_CLICKED BUTTON5_CLICKED \
     BUTTON5_DOUBLE_CLICKED BUTTON5_PRESSED BUTTON5_RELEASED BUTTON5_TRIPLE_CLICKED BUTTON_ALT BUTTON_CTRL \
     BUTTON_SHIFT COLOR_BLACK COLOR_BLUE COLOR_CYAN COLOR_GREEN COLOR_MAGENTA COLOR_RED COLOR_WHITE COLOR_YELLOW ERR \
     KEY_A1 KEY_A3 KEY_B2 KEY_BACKSPACE KEY_BEG KEY_BREAK KEY_BTAB KEY_C1 KEY_C3 KEY_CANCEL KEY_CATAB KEY_CLEAR \
     KEY_CLOSE KEY_COMMAND KEY_COPY KEY_CREATE KEY_CTAB KEY_DC KEY_DL KEY_DOWN KEY_EIC KEY_END KEY_ENTER KEY_EOL \
     KEY_EOS KEY_EXIT KEY_F0 KEY_F1 KEY_F10 KEY_F11 KEY_F12 KEY_F13 KEY_F14 KEY_F15 KEY_F16 KEY_F17 KEY_F18 KEY_F19 \
     KEY_F2 KEY_F20 KEY_F21 KEY_F22 KEY_F23 KEY_F24 KEY_F25 KEY_F26 KEY_F27 KEY_F28 KEY_F29 KEY_F3 KEY_F30 KEY_F31 \
     KEY_F32 KEY_F33 KEY_F34 KEY_F35 KEY_F36 KEY_F37 KEY_F38 KEY_F39 KEY_F4 KEY_F40 KEY_F41 KEY_F42 KEY_F43 KEY_F44 \
     KEY_F45 KEY_F46 KEY_F47 KEY_F48 KEY_F49 KEY_F5 KEY_F50 KEY_F51 KEY_F52 KEY_F53 KEY_F54 KEY_F55 KEY_F56 KEY_F57 \
     KEY_F58 KEY_F59 KEY_F6 KEY_F60 KEY_F61 KEY_F62 KEY_F63 KEY_F7 KEY_F8 KEY_F9 KEY_FIND KEY_HELP KEY_HOME KEY_IC \
     KEY_IL KEY_LEFT KEY_LL KEY_MARK KEY_MAX KEY_MESSAGE KEY_MIN KEY_MOUSE KEY_MOVE KEY_NEXT KEY_NPAGE KEY_OPEN \
     KEY_OPTIONS KEY_PPAGE KEY_PREVIOUS KEY_PRINT KEY_REDO KEY_REFERENCE KEY_REFRESH KEY_REPLACE KEY_RESET \
     KEY_RESIZE KEY_RESTART KEY_RESUME KEY_RIGHT KEY_SAVE KEY_SBEG KEY_SCANCEL KEY_SCOMMAND KEY_SCOPY KEY_SCREATE \
     KEY_SDC KEY_SDL KEY_SELECT KEY_SEND KEY_SEOL KEY_SEXIT KEY_SF KEY_SFIND KEY_SHELP KEY_SHOME KEY_SIC KEY_SLEFT \
     KEY_SMESSAGE KEY_SMOVE KEY_SNEXT KEY_SOPTIONS KEY_SPREVIOUS KEY_SPRINT KEY_SR KEY_SREDO KEY_SREPLACE KEY_SRESET \
     KEY_SRIGHT KEY_SRSUME KEY_SSAVE KEY_SSUSPEND KEY_STAB KEY_SUNDO KEY_SUSPEND KEY_UNDO KEY_UP OK \
     REPORT_MOUSE_POSITION assume_default_colors baudrate beep can_change_color cbreak color_content color_pair \
     curs_set def_prog_mode def_shell_mode delay_output doupdate echo endwin erasechar error filter flash flushinp \
     get_escdelay get_tabsize getmouse getsyx getwin halfdelay has_colors has_extended_color_support has_ic has_il \
     has_key init_color init_pair initscr intrflush is_term_resized isendwin keyname killchar longname meta \
     mouseinterval mousemask napms ncurses_version newpad newwin nl nocbreak noecho nonl noqiflush noraw \
     pair_content pair_number putp qiflush raw reset_prog_mode reset_shell_mode resetty resize_term resizeterm \
     savetty set_escdelay set_tabsize setsyx setupterm start_color termattrs termname tigetflag tigetnum tigetstr \
     tparm typeahead unctrl unget_wch ungetch ungetmouse update_lines_cols use_default_colors use_env version window \
     wrapper"),
    ("curses.ascii", "\
     ACK BEL BS CAN CR DC1 DC2 DC3 DC4 DEL DLE EM ENQ EOT ESC ETB ETX FF FS GS HT LF NAK NL NUL RS SI SO SOH SP STX \
     SUB SYN TAB US VT alt ascii controlnames ctrl isalnum isalpha isascii isblank iscntrl isctrl isdigit isgraph \
     islower ismeta isprint ispunct isspace isupper isxdigit unctrl"),
    ("curses.has_key", "\
     has_key"),
    ("curses.panel", "\
     bottom_panel error new_panel panel top_panel update_panels version"),
    ("curses.textpad", "\
     Textbox curses rectangle"),
    ("dataclasses", "\
     Field FrozenInstanceError InitVar KW_ONLY MISSING asdict astuple dataclass field fields is_dataclass \
     make_dataclass replace"),
    ("datetime", "\
     MAXYEAR MINYEAR UTC date datetime time timedelta timezone tzinfo"),
    ("dbm", "\
     error open whichdb"),
    ("dbm.dumb", "\
     error open"),
    ("dbm.gnu", "\
     error open open_flags"),
    ("dbm.ndbm", "\
     error library open"),
    ("dbm.sqlite3", "\
     BUILD_TABLE DELETE_KEY GET_SIZE ITER_KEYS LOOKUP_KEY MutableMapping Path STORE_KV closing error open os sqlite3 \
     suppress"),
    ("decimal", "\
     BasicContext Clamped Context ConversionSyntax Decimal DecimalException DecimalTuple DefaultContext \
     DivisionByZero DivisionImpossible DivisionUndefined ExtendedContext FloatOperation HAVE_CONTEXTVAR HAVE_THREADS \
     IEEEContext IEEE_CONTEXT_MAX_BITS Inexact InvalidContext InvalidOperation MAX_EMAX MAX_PREC MIN_EMIN MIN_ETINY \
     Overflow ROUND_05UP ROUND_CEILING ROUND_DOWN ROUND_FLOOR ROUND_HALF_DOWN ROUND_HALF_EVEN ROUND_HALF_UP ROUND_UP \
     Rounded Subnormal Underflow getcontext localcontext setcontext"),
    ("difflib", "\
     Differ HtmlDiff IS_CHARACTER_JUNK IS_LINE_JUNK Match SequenceMatcher context_diff diff_bytes get_close_matches \
     ndiff restore unified_diff"),
    ("dis", "\
     Bytecode EXTENDED_ARG HAVE_ARGUMENT Instruction cmp_op code_info dis disassemble disco distb findlabels \
     findlinestarts get_instructions hasarg hascompare hasconst hasexc hasfree hasjabs hasjrel hasjump haslocal \
     hasname opmap opname show_code stack_effect"),
    ("doctest", "\
     COMPARISON_FLAGS DONT_ACCEPT_BLANKLINE DONT_ACCEPT_TRUE_FOR_1 DebugRunner DocFileSuite DocTest DocTestFailure \
     DocTestFinder DocTestParser DocTestRunner DocTestSuite ELLIPSIS Example FAIL_FAST IGNORE_EXCEPTION_DETAIL \
     NORMALIZE_WHITESPACE OutputChecker REPORTING_FLAGS REPORT_CDIFF REPORT_NDIFF REPORT_ONLY_FIRST_FAILURE \
     REPORT_UDIFF SKIP UnexpectedException debug debug_src register_optionflag run_docstring_examples \
     script_from_examples set_unittest_reportflags testfile testmod testsource"),
    ("email", "\
     base64mime charset encoders errors feedparser generator header iterators message message_from_binary_file \
     message_from_bytes message_from_file message_from_string mime parser quoprimime utils"),
    ("email.base64mime", "\
     body_decode body_encode decode decodestring header_encode header_length"),
    ("email.charset", "\
     Charset add_alias add_charset add_codec"),
    ("email.contentmanager", "\
     ContentManager binascii email get_and_fixup_unknown_message_content get_message_content get_non_text_content \
     get_text_content quoprimime raw_data_manager set_bytes_content set_message_content set_text_content sys"),
    ("email.encoders", "\
     encode_7or8bit encode_base64 encode_noop encode_quopri"),
    ("email.errors", "\
     BoundaryError CharsetError CloseBoundaryNotFoundDefect FirstHeaderLineIsContinuationDefect HeaderDefect \
     HeaderMissingRequiredValue HeaderParseError HeaderWriteError InvalidBase64CharactersDefect \
     InvalidBase64LengthDefect InvalidBase64PaddingDefect InvalidDateDefect InvalidHeaderDefect \
     InvalidMultipartContentTransferEncodingDefect MalformedHeaderDefect MessageDefect MessageError \
     MessageParseError MisplacedEnvelopeHeaderDefect MissingHeaderBodySeparatorDefect MultipartConversionError \
     MultipartInvariantViolationDefect NoBoundaryInMultipartDefect NonASCIILocalPartDefect NonPrintableDefect \
     ObsoleteHeaderDefect StartBoundaryNotFoundDefect UndecodableBytesDefect"),
    ("email.feedparser", "\
     BytesFeedParser FeedParser"),
    ("email.generator", "\
     BytesGenerator DecodedGenerator Generator"),
    ("email.header", "\
     Header decode_header make_header"),
    ("email.headerregistry", "\
     Address AddressHeader BaseHeader ContentDispositionHeader ContentTransferEncodingHeader ContentTypeHeader \
     DateHeader Group HeaderRegistry MIMEVersionHeader MappingProxyType MessageIDHeader ParameterizedMIMEHeader \
     ReferencesHeader SingleAddressHeader UniqueAddressHeader UniqueDateHeader UniqueSingleAddressHeader \
     UniqueUnstructuredHeader UnstructuredHeader errors parser utils"),
    ("email.iterators", "\
     body_line_iterator typed_subpart_iterator walk"),
    ("email.message", "\
     EmailMessage Message"),
    ("email.mime", "\
    "),
    ("email.mime.application", "\
     MIMEApplication"),
    ("email.mime.audio", "\
     MIMEAudio"),
    ("email.mime.base", "\
     MIMEBase"),
    ("email.mime.image", "\
     MIMEImage"),
    ("email.mime.message", "\
     MIMEMessage"),
    ("email.mime.multipart", "\
     MIMEMultipart"),
    ("email.mime.nonmultipart", "\
     MIMENonMultipart"),
    ("email.mime.text", "\
     MIMEText"),
    ("email.parser", "\
     BytesFeedParser BytesHeaderParser BytesParser FeedParser HeaderParser Parser"),
    ("email.policy", "\
     Compat32 EmailPolicy HTTP Policy SMTP compat32 default strict"),
    ("email.quoprimime", "\
     body_decode body_encode body_length decode decodestring header_decode header_encode header_length quote unquote"),
    ("email.utils", "\
     collapse_rfc2231_value decode_params decode_rfc2231 encode_rfc2231 format_datetime formataddr formatdate \
     getaddresses make_msgid mktime_tz parseaddr parsedate parsedate_to_datetime parsedate_tz unquote"),
    ("encodings", "\
     CodecRegistryError aliases codecs normalize_encoding search_function sys utf_8 utf_8_sig"),
    ("enum", "\
     CONFORM CONTINUOUS EJECT Enum EnumCheck EnumDict EnumMeta EnumType Flag FlagBoundary IntEnum IntFlag KEEP \
     NAMED_FLAGS ReprEnum STRICT StrEnum UNIQUE auto global_enum global_enum_repr global_flag_repr global_str member \
     nonmember pickle_by_enum_name pickle_by_global_name property unique verify"),
    ("errno", "\
     E2BIG EACCES EADDRINUSE EADDRNOTAVAIL EADV EAFNOSUPPORT EAGAIN EALREADY EBADE EBADF EBADFD EBADMSG EBADR \
     EBADRQC EBADSLT EBFONT EBUSY ECANCELED ECHILD ECHRNG ECOMM ECONNABORTED ECONNREFUSED ECONNRESET EDEADLK \
     EDEADLOCK EDESTADDRREQ EDOM EDOTDOT EDQUOT EEXIST EFAULT EFBIG EHOSTDOWN EHOSTUNREACH EHWPOISON EIDRM EILSEQ \
     EINPROGRESS EINTR EINVAL EIO EISCONN EISDIR EISNAM EKEYEXPIRED EKEYREJECTED EKEYREVOKED EL2HLT EL2NSYNC EL3HLT \
     EL3RST ELIBACC ELIBBAD ELIBEXEC ELIBMAX ELIBSCN ELNRNG ELOOP EMEDIUMTYPE EMFILE EMLINK EMSGSIZE EMULTIHOP \
     ENAMETOOLONG ENAVAIL ENETDOWN ENETRESET ENETUNREACH ENFILE ENOANO ENOBUFS ENOCSI ENODATA ENODEV ENOENT ENOEXEC \
     ENOKEY ENOLCK ENOLINK ENOMEDIUM ENOMEM ENOMSG ENONET ENOPKG ENOPROTOOPT ENOSPC ENOSR ENOSTR ENOSYS ENOTBLK \
     ENOTCONN ENOTDIR ENOTEMPTY ENOTNAM ENOTRECOVERABLE ENOTSOCK ENOTSUP ENOTTY ENOTUNIQ ENXIO EOPNOTSUPP EOVERFLOW \
     EOWNERDEAD EPERM EPFNOSUPPORT EPIPE EPROTO EPROTONOSUPPORT EPROTOTYPE ERANGE EREMCHG EREMOTE EREMOTEIO ERESTART \
     ERFKILL EROFS ESHUTDOWN ESOCKTNOSUPPORT ESPIPE ESRCH ESRMNT ESTALE ESTRPIPE ETIME ETIMEDOUT ETOOMANYREFS \
     ETXTBSY EUCLEAN EUNATCH EUSERS EWOULDBLOCK EXDEV EXFULL errorcode"),
    ("faulthandler", "\
     cancel_dump_traceback_later disable dump_c_stack dump_traceback dump_traceback_later enable is_enabled register \
     unregister"),
    ("fcntl", "\
     DN_ACCESS DN_ATTRIB DN_CREATE DN_DELETE DN_MODIFY DN_MULTISHOT DN_RENAME FASYNC FD_CLOEXEC FICLONE FICLONERANGE \
     F_ADD_SEALS F_DUPFD F_DUPFD_CLOEXEC F_DUPFD_QUERY F_EXLCK F_GETFD F_GETFL F_GETLEASE F_GETLK F_GETLK64 F_GETOWN \
     F_GETOWN_EX F_GETPIPE_SZ F_GETSIG F_GET_FILE_RW_HINT F_GET_RW_HINT F_GET_SEALS F_NOTIFY F_OFD_GETLK F_OFD_SETLK \
     F_OFD_SETLKW F_OWNER_PGRP F_OWNER_PID F_OWNER_TID F_RDLCK F_SEAL_FUTURE_WRITE F_SEAL_GROW F_SEAL_SEAL \
     F_SEAL_SHRINK F_SEAL_WRITE F_SETFD F_SETFL F_SETLEASE F_SETLK F_SETLK64 F_SETLKW F_SETLKW64 F_SETOWN \
     F_SETOWN_EX F_SETPIPE_SZ F_SETSIG F_SET_FILE_RW_HINT F_SET_RW_HINT F_SHLCK F_UNLCK F_WRLCK LOCK_EX LOCK_MAND \
     LOCK_NB LOCK_READ LOCK_RW LOCK_SH LOCK_UN LOCK_WRITE RWH_WRITE_LIFE_EXTREME RWH_WRITE_LIFE_LONG \
     RWH_WRITE_LIFE_MEDIUM RWH_WRITE_LIFE_NONE RWH_WRITE_LIFE_NOT_SET RWH_WRITE_LIFE_SHORT fcntl flock ioctl lockf"),
    ("filecmp", "\
     DEFAULT_IGNORES clear_cache cmp cmpfiles dircmp"),
    ("fileinput", "\
     FileInput close filelineno filename fileno hook_compressed hook_encoded input isfirstline isstdin lineno \
     nextfile"),
    ("fnmatch", "\
     filter filterfalse fnmatch fnmatchcase translate"),
    ("fractions", "\
     Fraction"),
    ("ftplib", "\
     FTP FTP_TLS all_errors error_perm error_proto error_reply error_temp"),
    ("functools", "\
     Placeholder WRAPPER_ASSIGNMENTS WRAPPER_UPDATES cache cached_property cmp_to_key lru_cache partial \
     partialmethod reduce singledispatch singledispatchmethod total_ordering update_wrapper wraps"),
    ("gc", "\
     DEBUG_COLLECTABLE DEBUG_LEAK DEBUG_SAVEALL DEBUG_STATS DEBUG_UNCOLLECTABLE callbacks collect disable enable \
     freeze garbage get_count get_debug get_freeze_count get_objects get_referents get_referrers get_stats \
     get_threshold is_finalized is_tracked isenabled set_debug set_threshold unfreeze"),
    ("genericpath", "\
     ALLOW_MISSING commonprefix exists getatime getctime getmtime getsize isdevdrive isdir isfile isjunction islink \
     lexists samefile sameopenfile samestat"),
    ("getopt", "\
     GetoptError error getopt gnu_getopt"),
    ("getpass", "\
     GetPassWarning getpass getuser"),
    ("gettext", "\
     Catalog GNUTranslations NullTranslations bindtextdomain dgettext dngettext dnpgettext dpgettext find gettext \
     install ngettext npgettext pgettext textdomain translation"),
    ("glob", "\
     escape glob iglob translate"),
    ("graphlib", "\
     CycleError TopologicalSorter"),
    ("grp", "\
     getgrall getgrgid getgrnam struct_group"),
    ("gzip", "\
     BadGzipFile GzipFile compress decompress open"),
    ("hashlib", "\
     algorithms_available algorithms_guaranteed blake2b blake2s file_digest md5 new pbkdf2_hmac sha1 sha224 sha256 \
     sha384 sha3_224 sha3_256 sha3_384 sha3_512 sha512 shake_128 shake_256"),
    ("heapq", "\
     heapify heapify_max heappop heappop_max heappush heappush_max heappushpop heappushpop_max heapreplace \
     heapreplace_max merge nlargest nsmallest"),
    ("hmac", "\
     HMAC compare_digest digest digest_size new trans_36 trans_5C"),
    ("html", "\
     escape unescape"),
    ("html.entities", "\
     codepoint2name entitydefs html5 name2codepoint"),
    ("html.parser", "\
     HTMLParser"),
    ("http", "\
     HTTPMethod HTTPStatus"),
    ("http.client", "\
     BadStatusLine CannotSendHeader CannotSendRequest HTTPConnection HTTPException HTTPResponse HTTPSConnection \
     ImproperConnectionState IncompleteRead InvalidURL LineTooLong NotConnected RemoteDisconnected ResponseNotReady \
     UnimplementedFileMode UnknownProtocol UnknownTransferEncoding error responses"),
    ("http.cookiejar", "\
     Cookie CookieJar CookiePolicy DefaultCookiePolicy FileCookieJar LWPCookieJar LoadError MozillaCookieJar"),
    ("http.cookies", "\
     BaseCookie CookieError SimpleCookie"),
    ("http.server", "\
     BaseHTTPRequestHandler CGIHTTPRequestHandler HTTPSServer HTTPServer SimpleHTTPRequestHandler \
     ThreadingHTTPSServer ThreadingHTTPServer"),
    ("imaplib", "\
     IMAP4 IMAP4_SSL IMAP4_stream Int2AP Internaldate2tuple ParseFlags Time2Internaldate"),
    ("importlib", "\
     __import__ import_module invalidate_caches reload"),
    ("importlib.abc", "\
     ExecutionLoader FileLoader InspectLoader Loader MetaPathFinder PathEntryFinder ResourceLoader SourceLoader"),
    ("importlib.machinery", "\
     AppleFrameworkLoader BYTECODE_SUFFIXES BuiltinImporter DEBUG_BYTECODE_SUFFIXES EXTENSION_SUFFIXES \
     ExtensionFileLoader FileFinder FrozenImporter ModuleSpec NamespaceLoader OPTIMIZED_BYTECODE_SUFFIXES PathFinder \
     SOURCE_SUFFIXES SourceFileLoader SourcelessFileLoader WindowsRegistryFinder all_suffixes"),
    ("importlib.metadata", "\
     Distribution DistributionFinder PackageMetadata PackageNotFoundError distribution distributions entry_points \
     files metadata packages_distributions requires version"),
    ("importlib.metadata.diagnose", "\
     Distribution inspect run sys"),
    ("importlib.readers", "\
     FileReader MultiplexedPath NamespaceReader ZipReader"),
    ("importlib.resources", "\
     Anchor Package ResourceReader as_file contents files is_resource open_binary open_text path read_binary \
     read_text"),
    ("importlib.resources.abc", "\
     ResourceReader Traversable TraversableResources"),
    ("importlib.resources.readers", "\
     FileReader Iterator MultiplexedPath NamespaceReader ZipReader abc annotations collections contextlib itertools \
     only operator pathlib re remove_duplicates warnings zipfile"),
    ("importlib.resources.simple", "\
     BinaryIO List ResourceContainer ResourceHandle SimpleReader Traversable TraversableReader TraversableResources \
     abc io itertools"),
    ("importlib.simple", "\
     ResourceContainer ResourceHandle SimpleReader TraversableReader"),
    ("importlib.util", "\
     LazyLoader Loader MAGIC_NUMBER cache_from_source decode_source find_spec module_from_spec resolve_name \
     source_from_cache source_hash spec_from_file_location spec_from_loader"),
    ("inspect", "\
     AGEN_CLOSED AGEN_CREATED AGEN_RUNNING AGEN_SUSPENDED ArgInfo Arguments Attribute BlockFinder BoundArguments \
     BufferFlags CORO_CLOSED CORO_CREATED CORO_RUNNING CORO_SUSPENDED CO_ASYNC_GENERATOR CO_COROUTINE CO_GENERATOR \
     CO_HAS_DOCSTRING CO_ITERABLE_COROUTINE CO_METHOD CO_NESTED CO_NEWLOCALS CO_NOFREE CO_OPTIMIZED CO_VARARGS \
     CO_VARKEYWORDS ClassFoundException ClosureVars EndOfBlock FrameInfo FullArgSpec GEN_CLOSED GEN_CREATED \
     GEN_RUNNING GEN_SUSPENDED Parameter Signature TPFLAGS_IS_ABSTRACT Traceback classify_class_attrs cleandoc \
     currentframe findsource formatannotation formatannotationrelativeto formatargvalues get_annotations getabsfile \
     getargs getargvalues getasyncgenlocals getasyncgenstate getattr_static getblock getcallargs getclasstree \
     getclosurevars getcomments getcoroutinelocals getcoroutinestate getdoc getfile getframeinfo getfullargspec \
     getgeneratorlocals getgeneratorstate getinnerframes getlineno getmembers getmembers_static getmodule \
     getmodulename getmro getouterframes getsource getsourcefile getsourcelines indentsize isabstract isasyncgen \
     isasyncgenfunction isawaitable isbuiltin isclass iscode iscoroutine iscoroutinefunction isdatadescriptor \
     isframe isfunction isgenerator isgeneratorfunction isgetsetdescriptor ismemberdescriptor ismethod \
     ismethoddescriptor ismethodwrapper ismodule ispackage isroutine istraceback markcoroutinefunction signature \
     stack trace unwrap walktree"),
    ("io", "\
     BlockingIOError BufferedIOBase BufferedRWPair BufferedRandom BufferedReader BufferedWriter BytesIO \
     DEFAULT_BUFFER_SIZE FileIO IOBase IncrementalNewlineDecoder RawIOBase Reader SEEK_CUR SEEK_END SEEK_SET \
     StringIO TextIOBase TextIOWrapper UnsupportedOperation Writer open open_code text_encoding"),
    ("ipaddress", "\
     AddressValueError IPV4LENGTH IPV6LENGTH IPv4Address IPv4Interface IPv4Network IPv6Address IPv6Interface \
     IPv6Network NetmaskValueError collapse_addresses functools get_mixed_type_key ip_address ip_interface \
     ip_network summarize_address_range v4_int_to_packed v6_int_to_packed"),
    ("itertools", "\
     accumulate batched chain combinations combinations_with_replacement compress count cycle dropwhile filterfalse \
     groupby islice pairwise permutations product repeat starmap takewhile tee zip_longest"),
    ("json", "\
     JSONDecodeError JSONDecoder JSONEncoder dump dumps load loads"),
    ("json.decoder", "\
     JSONDecodeError JSONDecoder"),
    ("json.encoder", "\
     ESCAPE ESCAPE_ASCII ESCAPE_DCT HAS_UTF8 INFINITY JSONEncoder c_encode_basestring c_encode_basestring_ascii \
     c_make_encoder encode_basestring encode_basestring_ascii py_encode_basestring py_encode_basestring_ascii re"),
    ("json.scanner", "\
     make_scanner"),
    ("json.tool", "\
     argparse can_colorize get_theme json main re sys"),
    ("keyword", "\
     iskeyword issoftkeyword kwlist softkwlist"),
    ("linecache", "\
     checkcache clearcache getline lazycache"),
    ("locale", "\
     CHAR_MAX Error LC_ALL LC_COLLATE LC_CTYPE LC_MESSAGES LC_MONETARY LC_NUMERIC LC_TIME atof atoi currency \
     format_string getdefaultlocale getencoding getlocale getpreferredencoding localeconv normalize setlocale str \
     strcoll strxfrm"),
    ("logging", "\
     BASIC_FORMAT BufferingFormatter CRITICAL DEBUG ERROR FATAL FileHandler Filter Formatter Handler INFO LogRecord \
     Logger LoggerAdapter NOTSET NullHandler StreamHandler WARN WARNING addLevelName basicConfig captureWarnings \
     critical debug disable error exception fatal getHandlerByName getHandlerNames getLevelName getLevelNamesMapping \
     getLogRecordFactory getLogger getLoggerClass info lastResort log makeLogRecord raiseExceptions \
     setLogRecordFactory setLoggerClass shutdown warn warning"),
    ("logging.config", "\
     BaseConfigurator ConvertingDict ConvertingList ConvertingMixin ConvertingTuple DEFAULT_LOGGING_CONFIG_PORT \
     DictConfigurator IDENTIFIER RESET_ERROR StreamRequestHandler ThreadingTCPServer dictConfig dictConfigClass \
     errno fileConfig functools io listen logging os queue re stopListening struct threading traceback valid_ident"),
    ("logging.handlers", "\
     BaseRotatingHandler BufferingHandler DEFAULT_HTTP_LOGGING_PORT DEFAULT_SOAP_LOGGING_PORT \
     DEFAULT_TCP_LOGGING_PORT DEFAULT_UDP_LOGGING_PORT DatagramHandler HTTPHandler MemoryHandler NTEventLogHandler \
     QueueHandler QueueListener RotatingFileHandler SMTPHandler SYSLOG_TCP_PORT SYSLOG_UDP_PORT SocketHandler \
     SysLogHandler TimedRotatingFileHandler WatchedFileHandler copy io logging os pickle queue re socket struct \
     threading time"),
    ("lzma", "\
     CHECK_CRC32 CHECK_CRC64 CHECK_ID_MAX CHECK_NONE CHECK_SHA256 CHECK_UNKNOWN FILTER_ARM FILTER_ARMTHUMB \
     FILTER_DELTA FILTER_IA64 FILTER_LZMA1 FILTER_LZMA2 FILTER_POWERPC FILTER_SPARC FILTER_X86 FORMAT_ALONE \
     FORMAT_AUTO FORMAT_RAW FORMAT_XZ LZMACompressor LZMADecompressor LZMAError LZMAFile MF_BT2 MF_BT3 MF_BT4 MF_HC3 \
     MF_HC4 MODE_FAST MODE_NORMAL PRESET_DEFAULT PRESET_EXTREME compress decompress is_check_supported open"),
    ("mailbox", "\
     Babyl BabylMessage Error ExternalClashError FormatError MH MHMessage MMDF MMDFMessage Mailbox Maildir \
     MaildirMessage Message NoSuchMailboxError NotEmptyError mbox mboxMessage"),
    ("marshal", "\
     dump dumps load loads version"),
    ("math", "\
     acos acosh asin asinh atan atan2 atanh cbrt ceil comb copysign cos cosh degrees dist e erf erfc exp exp2 expm1 \
     fabs factorial floor fma fmod frexp fsum gamma gcd hypot inf isclose isfinite isinf isnan isqrt lcm ldexp \
     lgamma log log10 log1p log2 modf nan nextafter perm pi pow prod radians remainder sin sinh sqrt sumprod tan \
     tanh tau trunc ulp"),
    ("mimetypes", "\
     MimeTypes add_type common_types encodings_map guess_all_extensions guess_extension guess_file_type guess_type \
     init inited knownfiles read_mime_types suffix_map types_map"),
    ("mmap", "\
     ACCESS_COPY ACCESS_DEFAULT ACCESS_READ ACCESS_WRITE ALLOCATIONGRANULARITY MADV_DODUMP MADV_DOFORK MADV_DONTDUMP \
     MADV_DONTFORK MADV_DONTNEED MADV_FREE MADV_HUGEPAGE MADV_HWPOISON MADV_MERGEABLE MADV_NOHUGEPAGE MADV_NORMAL \
     MADV_RANDOM MADV_REMOVE MADV_SEQUENTIAL MADV_UNMERGEABLE MADV_WILLNEED MAP_32BIT MAP_ANON MAP_ANONYMOUS \
     MAP_DENYWRITE MAP_EXECUTABLE MAP_NORESERVE MAP_POPULATE MAP_PRIVATE MAP_SHARED MAP_STACK PAGESIZE PROT_EXEC \
     PROT_READ PROT_WRITE error mmap"),
    ("modulefinder", "\
     AddPackagePath Module ModuleFinder ReplacePackage dis importlib io marshal os packagePathMap replacePackageMap \
     sys test"),
    ("multiprocessing", "\
     Array AuthenticationError Barrier BoundedSemaphore BufferTooShort Condition Event JoinableQueue Lock Manager \
     Pipe Pool Process ProcessError Queue RLock RawArray RawValue Semaphore SimpleQueue TimeoutError Value \
     active_children allow_connection_pickling cpu_count current_process freeze_support get_all_start_methods \
     get_context get_logger get_start_method log_to_stderr parent_process reducer set_executable \
     set_forkserver_preload set_start_method"),
    ("multiprocessing.connection", "\
     Client Listener Pipe wait"),
    ("multiprocessing.context", "\
    "),
    ("multiprocessing.dummy", "\
     Barrier BoundedSemaphore Condition Event JoinableQueue Lock Manager Pipe Pool Process Queue RLock Semaphore \
     active_children current_process freeze_support"),
    ("multiprocessing.dummy.connection", "\
     Client Listener Pipe"),
    ("multiprocessing.forkserver", "\
     connect_to_new_process ensure_running get_inherited_fds set_forkserver_preload"),
    ("multiprocessing.heap", "\
     BufferWrapper"),
    ("multiprocessing.managers", "\
     BaseManager BaseProxy SharedMemoryManager SyncManager Token"),
    ("multiprocessing.pool", "\
     Pool ThreadPool"),
    ("multiprocessing.popen_fork", "\
     Popen"),
    ("multiprocessing.popen_forkserver", "\
     Popen"),
    ("multiprocessing.popen_spawn_posix", "\
     Popen"),
    ("multiprocessing.process", "\
     BaseProcess active_children current_process parent_process"),
    ("multiprocessing.queues", "\
     JoinableQueue Queue SimpleQueue"),
    ("multiprocessing.reduction", "\
     DupFd ForkingPickler dump recv_handle recvfds register send_handle sendfds"),
    ("multiprocessing.resource_sharer", "\
     DupFd stop"),
    ("multiprocessing.resource_tracker", "\
     ensure_running register unregister"),
    ("multiprocessing.shared_memory", "\
     ShareableList SharedMemory"),
    ("multiprocessing.sharedctypes", "\
     Array RawArray RawValue Value copy synchronized"),
    ("multiprocessing.spawn", "\
     _main freeze_support get_command_line get_executable get_preparation_data import_main_path set_executable"),
    ("multiprocessing.synchronize", "\
     BoundedSemaphore Condition Event Lock RLock Semaphore"),
    ("multiprocessing.util", "\
     Finalize ForkAwareLocal ForkAwareThreadLock SUBDEBUG SUBWARNING close_all_fds_except debug get_logger \
     get_temp_dir info is_exiting log_to_stderr register_after_fork sub_debug sub_warning warn"),
    ("netrc", "\
     NetrcParseError netrc"),
    ("ntpath", "\
     ALLOW_MISSING abspath altsep basename commonpath commonprefix curdir defpath devnull dirname exists expanduser \
     expandvars extsep getatime getctime getmtime getsize isabs isdevdrive isdir isfile isjunction islink ismount \
     isreserved join lexists normcase normpath pardir pathsep realpath relpath samefile sameopenfile samestat sep \
     split splitdrive splitext splitroot supports_unicode_filenames"),
    ("nturl2path", "\
     pathname2url url2pathname warnings"),
    ("numbers", "\
     Complex Integral Number Rational Real"),
    ("opcode", "\
     EXTENDED_ARG HAVE_ARGUMENT cmp_op hasarg hascompare hasconst hasexc hasfree hasjabs hasjrel hasjump haslocal \
     hasname opmap opname stack_effect"),
    ("operator", "\
     abs add and_ attrgetter call concat contains countOf delitem eq floordiv ge getitem gt iadd iand iconcat \
     ifloordiv ilshift imatmul imod imul index indexOf inv invert ior ipow irshift is_ is_none is_not is_not_none \
     isub itemgetter itruediv ixor le length_hint lshift lt matmul methodcaller mod mul ne neg not_ or_ pos pow \
     rshift setitem sub truediv truth xor"),
    ("optparse", "\
     BadOptionError HelpFormatter IndentedHelpFormatter OptParseError Option OptionConflictError OptionContainer \
     OptionError OptionGroup OptionParser OptionValueError SUPPRESS_HELP SUPPRESS_USAGE TitledHelpFormatter Values \
     check_choice make_option"),
    ("os", "\
     CLD_CONTINUED CLD_DUMPED CLD_EXITED CLD_KILLED CLD_STOPPED CLD_TRAPPED CLONE_FILES CLONE_FS CLONE_NEWCGROUP \
     CLONE_NEWIPC CLONE_NEWNET CLONE_NEWNS CLONE_NEWPID CLONE_NEWTIME CLONE_NEWUSER CLONE_NEWUTS CLONE_SIGHAND \
     CLONE_SYSVSEM CLONE_THREAD CLONE_VM DirEntry EFD_CLOEXEC EFD_NONBLOCK EFD_SEMAPHORE EX_CANTCREAT EX_CONFIG \
     EX_DATAERR EX_IOERR EX_NOHOST EX_NOINPUT EX_NOPERM EX_NOUSER EX_OK EX_OSERR EX_OSFILE EX_PROTOCOL EX_SOFTWARE \
     EX_TEMPFAIL EX_UNAVAILABLE EX_USAGE F_LOCK F_OK F_TEST F_TLOCK F_ULOCK GRND_NONBLOCK GRND_RANDOM \
     MFD_ALLOW_SEALING MFD_CLOEXEC MFD_HUGETLB MFD_HUGE_16GB MFD_HUGE_16MB MFD_HUGE_1GB MFD_HUGE_1MB MFD_HUGE_256MB \
     MFD_HUGE_2GB MFD_HUGE_2MB MFD_HUGE_32MB MFD_HUGE_512KB MFD_HUGE_512MB MFD_HUGE_64KB MFD_HUGE_8MB MFD_HUGE_MASK \
     MFD_HUGE_SHIFT NGROUPS_MAX O_ACCMODE O_APPEND O_ASYNC O_CLOEXEC O_CREAT O_DIRECT O_DIRECTORY O_DSYNC O_EXCL \
     O_FSYNC O_LARGEFILE O_NDELAY O_NOATIME O_NOCTTY O_NOFOLLOW O_NONBLOCK O_PATH O_RDONLY O_RDWR O_RSYNC O_SYNC \
     O_TMPFILE O_TRUNC O_WRONLY PIDFD_NONBLOCK POSIX_FADV_DONTNEED POSIX_FADV_NOREUSE POSIX_FADV_NORMAL \
     POSIX_FADV_RANDOM POSIX_FADV_SEQUENTIAL POSIX_FADV_WILLNEED POSIX_SPAWN_CLOSE POSIX_SPAWN_CLOSEFROM \
     POSIX_SPAWN_DUP2 POSIX_SPAWN_OPEN PRIO_PGRP PRIO_PROCESS PRIO_USER P_ALL P_NOWAIT P_NOWAITO P_PGID P_PID \
     P_PIDFD P_WAIT RTLD_DEEPBIND RTLD_GLOBAL RTLD_LAZY RTLD_LOCAL RTLD_NODELETE RTLD_NOLOAD RTLD_NOW RWF_APPEND \
     RWF_DSYNC RWF_HIPRI RWF_NOWAIT RWF_SYNC R_OK SCHED_BATCH SCHED_DEADLINE SCHED_FIFO SCHED_IDLE SCHED_NORMAL \
     SCHED_OTHER SCHED_RESET_ON_FORK SCHED_RR SEEK_CUR SEEK_DATA SEEK_END SEEK_HOLE SEEK_SET SPLICE_F_MORE \
     SPLICE_F_MOVE SPLICE_F_NONBLOCK ST_APPEND ST_MANDLOCK ST_NOATIME ST_NODEV ST_NODIRATIME ST_NOEXEC ST_NOSUID \
     ST_RDONLY ST_RELATIME ST_SYNCHRONOUS ST_WRITE TFD_CLOEXEC TFD_NONBLOCK TFD_TIMER_ABSTIME \
     TFD_TIMER_CANCEL_ON_SET TMP_MAX WCONTINUED WCOREDUMP WEXITED WEXITSTATUS WIFCONTINUED WIFEXITED WIFSIGNALED \
     WIFSTOPPED WNOHANG WNOWAIT WSTOPPED WSTOPSIG WTERMSIG WUNTRACED W_OK XATTR_CREATE XATTR_REPLACE XATTR_SIZE_MAX \
     X_OK _exit abort access altsep chdir chmod chown chroot close closerange confstr confstr_names copy_file_range \
     cpu_count ctermid curdir defpath device_encoding devnull dup dup2 environ environb error eventfd eventfd_read \
     eventfd_write execl execle execlp execlpe execv execve execvp execvpe extsep fchdir fchmod fchown fdatasync \
     fdopen fork forkpty fpathconf fsdecode fsencode fspath fstat fstatvfs fsync ftruncate fwalk get_blocking \
     get_exec_path get_inheritable get_terminal_size getcwd getcwdb getegid getenv getenvb geteuid getgid \
     getgrouplist getgroups getloadavg getlogin getpgid getpgrp getpid getppid getpriority getrandom getresgid \
     getresuid getsid getuid getxattr grantpt initgroups isatty kill killpg lchown linesep link listdir listxattr \
     lockf login_tty lseek lstat major makedev makedirs memfd_create minor mkdir mkfifo mknod name nice open openpty \
     pardir path pathconf pathconf_names pathsep pidfd_open pipe pipe2 popen posix_fadvise posix_fallocate \
     posix_openpt posix_spawn posix_spawnp pread preadv ptsname putenv pwrite pwritev read readinto readlink readv \
     register_at_fork reload_environ remove removedirs removexattr rename renames replace rmdir scandir \
     sched_get_priority_max sched_get_priority_min sched_getaffinity sched_getparam sched_getscheduler sched_param \
     sched_rr_get_interval sched_setaffinity sched_setparam sched_setscheduler sched_yield sendfile sep set_blocking \
     set_inheritable setegid seteuid setgid setgroups setns setpgid setpgrp setpriority setregid setresgid setresuid \
     setreuid setsid setuid setxattr spawnl spawnle spawnlp spawnlpe spawnv spawnve spawnvp spawnvpe splice stat \
     stat_result statvfs statvfs_result strerror supports_bytes_environ symlink sync sysconf sysconf_names system \
     tcgetpgrp tcsetpgrp terminal_size timerfd_create timerfd_gettime timerfd_gettime_ns timerfd_settime \
     timerfd_settime_ns times times_result truncate ttyname umask uname uname_result unlink unlockpt unsetenv \
     unshare urandom utime wait wait3 wait4 waitid waitid_result waitpid waitstatus_to_exitcode walk write writev"),
    ("os.path", "\
     ALLOW_MISSING abspath altsep basename commonpath commonprefix curdir defpath devnull dirname exists expanduser \
     expandvars extsep getatime getctime getmtime getsize isabs isdevdrive isdir isfile isjunction islink ismount \
     join lexists normcase normpath pardir pathsep realpath relpath samefile sameopenfile samestat sep split \
     splitdrive splitext splitroot supports_unicode_filenames"),
    ("pathlib", "\
     Path PosixPath PurePath PurePosixPath PureWindowsPath UnsupportedOperation WindowsPath"),
    ("pathlib.types", "\
     ABC Optional Path PathInfo Protocol PurePath abstractmethod copyfileobj ensure_different_files \
     ensure_distinct_paths magic_open runtime_checkable text_encoding"),
    ("pdb", "\
     Pdb get_default_backend help pm post_mortem run runcall runctx runeval set_default_backend set_trace"),
    ("pickle", "\
     ADDITEMS APPEND APPENDS BINBYTES BINBYTES8 BINFLOAT BINGET BININT BININT1 BININT2 BINPERSID BINPUT BINSTRING \
     BINUNICODE BINUNICODE8 BUILD BYTEARRAY8 DEFAULT_PROTOCOL DICT DUP EMPTY_DICT EMPTY_LIST EMPTY_SET EMPTY_TUPLE \
     EXT1 EXT2 EXT4 FALSE FLOAT FRAME FROZENSET GET GLOBAL HIGHEST_PROTOCOL INST INT LIST LONG LONG1 LONG4 \
     LONG_BINGET LONG_BINPUT MARK MEMOIZE NEWFALSE NEWOBJ NEWOBJ_EX NEWTRUE NEXT_BUFFER NONE OBJ PERSID POP POP_MARK \
     PROTO PUT PickleBuffer PickleError Pickler PicklingError READONLY_BUFFER REDUCE SETITEM SETITEMS SHORT_BINBYTES \
     SHORT_BINSTRING SHORT_BINUNICODE STACK_GLOBAL STOP STRING TRUE TUPLE TUPLE1 TUPLE2 TUPLE3 UNICODE Unpickler \
     UnpicklingError dump dumps load loads"),
    ("pickletools", "\
     dis genops optimize"),
    ("pkgutil", "\
     ModuleInfo extend_path get_data get_importer iter_importers iter_modules read_code walk_packages"),
    ("platform", "\
     AndroidVer IOSVersionInfo android_ver architecture collections freedesktop_os_release functools \
     invalidate_caches ios_ver itertools java_ver libc_ver mac_ver machine node os platform processor python_branch \
     python_build python_compiler python_implementation python_revision python_version python_version_tuple re \
     release sys system system_alias uname uname_result version win32_edition win32_is_iot win32_ver"),
    ("plistlib", "\
     FMT_BINARY FMT_XML InvalidFileException UID dump dumps load loads"),
    ("poplib", "\
     POP3 POP3_SSL error_proto"),
    ("posix", "\
     CLD_CONTINUED CLD_DUMPED CLD_EXITED CLD_KILLED CLD_STOPPED CLD_TRAPPED CLONE_FILES CLONE_FS CLONE_NEWCGROUP \
     CLONE_NEWIPC CLONE_NEWNET CLONE_NEWNS CLONE_NEWPID CLONE_NEWTIME CLONE_NEWUSER CLONE_NEWUTS CLONE_SIGHAND \
     CLONE_SYSVSEM CLONE_THREAD CLONE_VM DirEntry EFD_CLOEXEC EFD_NONBLOCK EFD_SEMAPHORE EX_CANTCREAT EX_CONFIG \
     EX_DATAERR EX_IOERR EX_NOHOST EX_NOINPUT EX_NOPERM EX_NOUSER EX_OK EX_OSERR EX_OSFILE EX_PROTOCOL EX_SOFTWARE \
     EX_TEMPFAIL EX_UNAVAILABLE EX_USAGE F_LOCK F_OK F_TEST F_TLOCK F_ULOCK GRND_NONBLOCK GRND_RANDOM \
     MFD_ALLOW_SEALING MFD_CLOEXEC MFD_HUGETLB MFD_HUGE_16GB MFD_HUGE_16MB MFD_HUGE_1GB MFD_HUGE_1MB MFD_HUGE_256MB \
     MFD_HUGE_2GB MFD_HUGE_2MB MFD_HUGE_32MB MFD_HUGE_512KB MFD_HUGE_512MB MFD_HUGE_64KB MFD_HUGE_8MB MFD_HUGE_MASK \
     MFD_HUGE_SHIFT NGROUPS_MAX O_ACCMODE O_APPEND O_ASYNC O_CLOEXEC O_CREAT O_DIRECT O_DIRECTORY O_DSYNC O_EXCL \
     O_FSYNC O_LARGEFILE O_NDELAY O_NOATIME O_NOCTTY O_NOFOLLOW O_NONBLOCK O_PATH O_RDONLY O_RDWR O_RSYNC O_SYNC \
     O_TMPFILE O_TRUNC O_WRONLY PIDFD_NONBLOCK POSIX_FADV_DONTNEED POSIX_FADV_NOREUSE POSIX_FADV_NORMAL \
     POSIX_FADV_RANDOM POSIX_FADV_SEQUENTIAL POSIX_FADV_WILLNEED POSIX_SPAWN_CLOSE POSIX_SPAWN_CLOSEFROM \
     POSIX_SPAWN_DUP2 POSIX_SPAWN_OPEN PRIO_PGRP PRIO_PROCESS PRIO_USER P_ALL P_PGID P_PID P_PIDFD RTLD_DEEPBIND \
     RTLD_GLOBAL RTLD_LAZY RTLD_LOCAL RTLD_NODELETE RTLD_NOLOAD RTLD_NOW RWF_APPEND RWF_DSYNC RWF_HIPRI RWF_NOWAIT \
     RWF_SYNC R_OK SCHED_BATCH SCHED_DEADLINE SCHED_FIFO SCHED_IDLE SCHED_NORMAL SCHED_OTHER SCHED_RESET_ON_FORK \
     SCHED_RR SEEK_DATA SEEK_HOLE SPLICE_F_MORE SPLICE_F_MOVE SPLICE_F_NONBLOCK ST_APPEND ST_MANDLOCK ST_NOATIME \
     ST_NODEV ST_NODIRATIME ST_NOEXEC ST_NOSUID ST_RDONLY ST_RELATIME ST_SYNCHRONOUS ST_WRITE TFD_CLOEXEC \
     TFD_NONBLOCK TFD_TIMER_ABSTIME TFD_TIMER_CANCEL_ON_SET TMP_MAX WCONTINUED WCOREDUMP WEXITED WEXITSTATUS \
     WIFCONTINUED WIFEXITED WIFSIGNALED WIFSTOPPED WNOHANG WNOWAIT WSTOPPED WSTOPSIG WTERMSIG WUNTRACED W_OK \
     XATTR_CREATE XATTR_REPLACE XATTR_SIZE_MAX X_OK abort access chdir chmod chown chroot close closerange confstr \
     confstr_names copy_file_range cpu_count ctermid device_encoding dup dup2 environ error eventfd eventfd_read \
     eventfd_write execv execve fchdir fchmod fchown fdatasync fork forkpty fpathconf fspath fstat fstatvfs fsync \
     ftruncate get_blocking get_inheritable get_terminal_size getcwd getcwdb getegid geteuid getgid getgrouplist \
     getgroups getloadavg getlogin getpgid getpgrp getpid getppid getpriority getrandom getresgid getresuid getsid \
     getuid getxattr grantpt initgroups isatty kill killpg lchown link listdir listxattr lockf login_tty lseek lstat \
     major makedev memfd_create minor mkdir mkfifo mknod nice open openpty pathconf pathconf_names pidfd_open pipe \
     pipe2 posix_fadvise posix_fallocate posix_openpt posix_spawn posix_spawnp pread preadv ptsname putenv pwrite \
     pwritev read readinto readlink readv register_at_fork remove removexattr rename replace rmdir scandir \
     sched_get_priority_max sched_get_priority_min sched_getaffinity sched_getparam sched_getscheduler sched_param \
     sched_rr_get_interval sched_setaffinity sched_setparam sched_setscheduler sched_yield sendfile set_blocking \
     set_inheritable setegid seteuid setgid setgroups setns setpgid setpgrp setpriority setregid setresgid setresuid \
     setreuid setsid setuid setxattr splice stat stat_result statvfs statvfs_result strerror symlink sync sysconf \
     sysconf_names system tcgetpgrp tcsetpgrp terminal_size timerfd_create timerfd_gettime timerfd_gettime_ns \
     timerfd_settime timerfd_settime_ns times times_result truncate ttyname umask uname uname_result unlink unlockpt \
     unsetenv unshare urandom utime wait wait3 wait4 waitid waitid_result waitpid waitstatus_to_exitcode write \
     writev"),
    ("posixpath", "\
     ALLOW_MISSING abspath altsep basename commonpath commonprefix curdir defpath devnull dirname exists expanduser \
     expandvars extsep getatime getctime getmtime getsize isabs isdevdrive isdir isfile isjunction islink ismount \
     join lexists normcase normpath pardir pathsep realpath relpath samefile sameopenfile samestat sep split \
     splitdrive splitext splitroot supports_unicode_filenames"),
    ("pprint", "\
     PrettyPrinter isreadable isrecursive pformat pp pprint saferepr"),
    ("profile", "\
     Profile run runctx"),
    ("pstats", "\
     FunctionProfile SortKey Stats StatsProfile"),
    ("pty", "\
     fork openpty spawn"),
    ("pwd", "\
     getpwall getpwnam getpwuid struct_passwd"),
    ("py_compile", "\
     PyCompileError PycInvalidationMode compile main"),
    ("pyclbr", "\
     Class Function readmodule readmodule_ex"),
    ("pydoc", "\
     help"),
    ("pydoc_data", "\
    "),
    ("pyexpat", "\
     EXPAT_VERSION ErrorString ExpatError ParserCreate XMLParserType XML_PARAM_ENTITY_PARSING_ALWAYS \
     XML_PARAM_ENTITY_PARSING_NEVER XML_PARAM_ENTITY_PARSING_UNLESS_STANDALONE error errors expat_CAPI features \
     model native_encoding version_info"),
    ("queue", "\
     Empty Full LifoQueue PriorityQueue Queue ShutDown SimpleQueue"),
    ("quopri", "\
     decode decodestring encode encodestring"),
    ("random", "\
     Random SystemRandom betavariate binomialvariate choice choices expovariate gammavariate gauss getrandbits \
     getstate lognormvariate normalvariate paretovariate randbytes randint random randrange sample seed setstate \
     shuffle triangular uniform vonmisesvariate weibullvariate"),
    ("re", "\
     A ASCII DOTALL I IGNORECASE L LOCALE M MULTILINE Match NOFLAG Pattern PatternError RegexFlag S U UNICODE \
     VERBOSE X compile error escape findall finditer fullmatch match purge search split sub subn"),
    ("readline", "\
     add_history append_history_file backend clear_history get_begidx get_completer get_completer_delims \
     get_completion_type get_current_history_length get_endidx get_history_item get_history_length get_line_buffer \
     insert_text parse_and_bind read_history_file read_init_file redisplay remove_history_item replace_history_item \
     set_auto_history set_completer set_completer_delims set_completion_display_matches_hook set_history_length \
     set_pre_input_hook set_startup_hook write_history_file"),
    ("reprlib", "\
     Repr recursive_repr repr"),
    ("resource", "\
     RLIMIT_AS RLIMIT_CORE RLIMIT_CPU RLIMIT_DATA RLIMIT_FSIZE RLIMIT_MEMLOCK RLIMIT_MSGQUEUE RLIMIT_NICE \
     RLIMIT_NOFILE RLIMIT_NPROC RLIMIT_OFILE RLIMIT_RSS RLIMIT_RTPRIO RLIMIT_RTTIME RLIMIT_SIGPENDING RLIMIT_STACK \
     RLIM_INFINITY RUSAGE_CHILDREN RUSAGE_SELF RUSAGE_THREAD error getpagesize getrlimit getrusage prlimit setrlimit \
     struct_rusage"),
    ("rlcompleter", "\
     Completer"),
    ("runpy", "\
     run_module run_path"),
    ("sched", "\
     scheduler"),
    ("secrets", "\
     SystemRandom choice compare_digest randbelow randbits token_bytes token_hex token_urlsafe"),
    ("select", "\
     EPOLLERR EPOLLET EPOLLEXCLUSIVE EPOLLHUP EPOLLIN EPOLLMSG EPOLLONESHOT EPOLLOUT EPOLLPRI EPOLLRDBAND EPOLLRDHUP \
     EPOLLRDNORM EPOLLWAKEUP EPOLLWRBAND EPOLLWRNORM EPOLL_CLOEXEC PIPE_BUF POLLERR POLLHUP POLLIN POLLMSG POLLNVAL \
     POLLOUT POLLPRI POLLRDBAND POLLRDHUP POLLRDNORM POLLWRBAND POLLWRNORM epoll error poll select"),
    ("selectors", "\
     ABCMeta BaseSelector DefaultSelector EVENT_READ EVENT_WRITE EpollSelector Mapping PollSelector SelectSelector \
     SelectorKey abstractmethod math namedtuple select sys"),
    ("shelve", "\
     BsdDbShelf DbfilenameShelf Shelf open"),
    ("shlex", "\
     join quote shlex split"),
    ("shutil", "\
     Error SameFileError SpecialFileError chown copy copy2 copyfile copyfileobj copymode copystat copytree \
     disk_usage get_archive_formats get_terminal_size get_unpack_formats ignore_patterns make_archive move \
     register_archive_format register_unpack_format rmtree unpack_archive unregister_archive_format \
     unregister_unpack_format which"),
    ("signal", "\
     Handlers ITIMER_PROF ITIMER_REAL ITIMER_VIRTUAL ItimerError NSIG SIGABRT SIGALRM SIGBUS SIGCHLD SIGCLD SIGCONT \
     SIGFPE SIGHUP SIGILL SIGINT SIGIO SIGIOT SIGKILL SIGPIPE SIGPOLL SIGPROF SIGPWR SIGQUIT SIGRTMAX SIGRTMIN \
     SIGSEGV SIGSTKFLT SIGSTOP SIGSYS SIGTERM SIGTRAP SIGTSTP SIGTTIN SIGTTOU SIGURG SIGUSR1 SIGUSR2 SIGVTALRM \
     SIGWINCH SIGXCPU SIGXFSZ SIG_BLOCK SIG_DFL SIG_IGN SIG_SETMASK SIG_UNBLOCK Sigmasks Signals alarm \
     default_int_handler getitimer getsignal pause pidfd_send_signal pthread_kill pthread_sigmask raise_signal \
     set_wakeup_fd setitimer siginterrupt signal sigpending sigtimedwait sigwait sigwaitinfo strsignal \
     struct_siginfo valid_signals"),
    ("site", "\
     ENABLE_USER_SITE PREFIXES USER_BASE USER_SITE abs_paths addpackage addsitedir addsitepackages \
     addusersitepackages builtins check_enableusersite enablerlcompleter errno execsitecustomize execusercustomize \
     gethistoryfile getsitepackages getuserbase getusersitepackages io main makepath os register_readline \
     removeduppaths setcopyright sethelper setquit stat sys venv"),
    ("smtplib", "\
     SMTP SMTPAuthenticationError SMTPConnectError SMTPDataError SMTPException SMTPHeloError SMTPNotSupportedError \
     SMTPRecipientsRefused SMTPResponseException SMTPSenderRefused SMTPServerDisconnected SMTP_SSL quoteaddr \
     quotedata"),
    ("socket", "\
     AF_ALG AF_APPLETALK AF_ASH AF_ATMPVC AF_ATMSVC AF_AX25 AF_BLUETOOTH AF_BRIDGE AF_CAN AF_DECnet AF_ECONET \
     AF_INET AF_INET6 AF_IPX AF_IRDA AF_KEY AF_LLC AF_NETBEUI AF_NETLINK AF_NETROM AF_PACKET AF_PPPOX AF_QIPCRTR \
     AF_RDS AF_ROSE AF_ROUTE AF_SECURITY AF_SNA AF_TIPC AF_UNIX AF_UNSPEC AF_VSOCK AF_WANPIPE AF_X25 AI_ADDRCONFIG \
     AI_ALL AI_CANONNAME AI_NUMERICHOST AI_NUMERICSERV AI_PASSIVE AI_V4MAPPED ALG_OP_DECRYPT ALG_OP_ENCRYPT \
     ALG_OP_SIGN ALG_OP_VERIFY ALG_SET_AEAD_ASSOCLEN ALG_SET_AEAD_AUTHSIZE ALG_SET_IV ALG_SET_KEY ALG_SET_OP \
     ALG_SET_PUBKEY AddressFamily BDADDR_ANY BDADDR_BREDR BDADDR_LE_PUBLIC BDADDR_LE_RANDOM BDADDR_LOCAL BTPROTO_HCI \
     BTPROTO_L2CAP BTPROTO_RFCOMM BTPROTO_SCO BT_CHANNEL_POLICY BT_CHANNEL_POLICY_BREDR_ONLY \
     BT_CHANNEL_POLICY_BREDR_PREFERRED BT_CODEC BT_DEFER_SETUP BT_FLUSHABLE BT_FLUSHABLE_OFF BT_FLUSHABLE_ON \
     BT_ISO_QOS BT_MODE BT_MODE_BASIC BT_MODE_ERTM BT_MODE_EXT_FLOWCTL BT_MODE_LE_FLOWCTL BT_MODE_STREAMING BT_PHY \
     BT_PHY_BR_1M_1SLOT BT_PHY_BR_1M_3SLOT BT_PHY_BR_1M_5SLOT BT_PHY_EDR_2M_1SLOT BT_PHY_EDR_2M_3SLOT \
     BT_PHY_EDR_2M_5SLOT BT_PHY_EDR_3M_1SLOT BT_PHY_EDR_3M_3SLOT BT_PHY_EDR_3M_5SLOT BT_PHY_LE_1M_RX BT_PHY_LE_1M_TX \
     BT_PHY_LE_2M_RX BT_PHY_LE_2M_TX BT_PHY_LE_CODED_RX BT_PHY_LE_CODED_TX BT_PKT_STATUS BT_POWER \
     BT_POWER_FORCE_ACTIVE_OFF BT_POWER_FORCE_ACTIVE_ON BT_RCVMTU BT_SECURITY BT_SECURITY_FIPS BT_SECURITY_HIGH \
     BT_SECURITY_LOW BT_SECURITY_MEDIUM BT_SECURITY_SDP BT_SNDMTU BT_VOICE BT_VOICE_CVSD_16BIT BT_VOICE_TRANSPARENT \
     BT_VOICE_TRANSPARENT_16BIT CAN_BCM CAN_BCM_CAN_FD_FRAME CAN_BCM_RX_ANNOUNCE_RESUME CAN_BCM_RX_CHANGED \
     CAN_BCM_RX_CHECK_DLC CAN_BCM_RX_DELETE CAN_BCM_RX_FILTER_ID CAN_BCM_RX_NO_AUTOTIMER CAN_BCM_RX_READ \
     CAN_BCM_RX_RTR_FRAME CAN_BCM_RX_SETUP CAN_BCM_RX_STATUS CAN_BCM_RX_TIMEOUT CAN_BCM_SETTIMER CAN_BCM_STARTTIMER \
     CAN_BCM_TX_ANNOUNCE CAN_BCM_TX_COUNTEVT CAN_BCM_TX_CP_CAN_ID CAN_BCM_TX_DELETE CAN_BCM_TX_EXPIRED \
     CAN_BCM_TX_READ CAN_BCM_TX_RESET_MULTI_IDX CAN_BCM_TX_SEND CAN_BCM_TX_SETUP CAN_BCM_TX_STATUS CAN_EFF_FLAG \
     CAN_EFF_MASK CAN_ERR_FLAG CAN_ERR_MASK CAN_ISOTP CAN_J1939 CAN_RAW CAN_RAW_ERR_FILTER CAN_RAW_FD_FRAMES \
     CAN_RAW_FILTER CAN_RAW_JOIN_FILTERS CAN_RAW_LOOPBACK CAN_RAW_RECV_OWN_MSGS CAN_RTR_FLAG CAN_SFF_MASK CAPI \
     CMSG_LEN CMSG_SPACE EAI_ADDRFAMILY EAI_AGAIN EAI_BADFLAGS EAI_FAIL EAI_FAMILY EAI_MEMORY EAI_NODATA EAI_NONAME \
     EAI_OVERFLOW EAI_SERVICE EAI_SOCKTYPE EAI_SYSTEM ETHERTYPE_ARP ETHERTYPE_IP ETHERTYPE_IPV6 ETHERTYPE_VLAN \
     ETH_P_ALL HCI_CHANNEL_CONTROL HCI_CHANNEL_LOGGING HCI_CHANNEL_MONITOR HCI_CHANNEL_RAW HCI_CHANNEL_USER \
     HCI_DATA_DIR HCI_DEV_NONE HCI_FILTER HCI_TIME_STAMP INADDR_ALLHOSTS_GROUP INADDR_ANY INADDR_BROADCAST \
     INADDR_LOOPBACK INADDR_MAX_LOCAL_GROUP INADDR_NONE INADDR_UNSPEC_GROUP IOCTL_VM_SOCKETS_GET_LOCAL_CID \
     IPPORT_RESERVED IPPORT_USERRESERVED IPPROTO_AH IPPROTO_DSTOPTS IPPROTO_EGP IPPROTO_ESP IPPROTO_FRAGMENT \
     IPPROTO_GRE IPPROTO_HOPOPTS IPPROTO_ICMP IPPROTO_ICMPV6 IPPROTO_IDP IPPROTO_IGMP IPPROTO_IP IPPROTO_IPIP \
     IPPROTO_IPV6 IPPROTO_MPTCP IPPROTO_NONE IPPROTO_PIM IPPROTO_PUP IPPROTO_RAW IPPROTO_ROUTING IPPROTO_RSVP \
     IPPROTO_SCTP IPPROTO_TCP IPPROTO_TP IPPROTO_UDP IPPROTO_UDPLITE IPV6_CHECKSUM IPV6_DONTFRAG IPV6_DSTOPTS \
     IPV6_HOPLIMIT IPV6_HOPOPTS IPV6_JOIN_GROUP IPV6_LEAVE_GROUP IPV6_MULTICAST_HOPS IPV6_MULTICAST_IF \
     IPV6_MULTICAST_LOOP IPV6_NEXTHOP IPV6_PATHMTU IPV6_PKTINFO IPV6_RECVDSTOPTS IPV6_RECVERR IPV6_RECVHOPLIMIT \
     IPV6_RECVHOPOPTS IPV6_RECVPATHMTU IPV6_RECVPKTINFO IPV6_RECVRTHDR IPV6_RECVTCLASS IPV6_RTHDR IPV6_RTHDRDSTOPTS \
     IPV6_RTHDR_TYPE_0 IPV6_TCLASS IPV6_UNICAST_HOPS IPV6_V6ONLY IP_ADD_MEMBERSHIP IP_ADD_SOURCE_MEMBERSHIP \
     IP_BIND_ADDRESS_NO_PORT IP_BLOCK_SOURCE IP_DEFAULT_MULTICAST_LOOP IP_DEFAULT_MULTICAST_TTL IP_DROP_MEMBERSHIP \
     IP_DROP_SOURCE_MEMBERSHIP IP_FREEBIND IP_HDRINCL IP_MAX_MEMBERSHIPS IP_MULTICAST_IF IP_MULTICAST_LOOP \
     IP_MULTICAST_TTL IP_OPTIONS IP_PKTINFO IP_RECVERR IP_RECVOPTS IP_RECVORIGDSTADDR IP_RECVRETOPTS IP_RECVTOS \
     IP_RECVTTL IP_RETOPTS IP_TOS IP_TRANSPARENT IP_TTL IP_UNBLOCK_SOURCE J1939_EE_INFO_NONE J1939_EE_INFO_TX_ABORT \
     J1939_FILTER_MAX J1939_IDLE_ADDR J1939_MAX_UNICAST_ADDR J1939_NLA_BYTES_ACKED J1939_NLA_PAD J1939_NO_ADDR \
     J1939_NO_NAME J1939_NO_PGN J1939_PGN_ADDRESS_CLAIMED J1939_PGN_ADDRESS_COMMANDED J1939_PGN_MAX \
     J1939_PGN_PDU1_MAX J1939_PGN_REQUEST L2CAP_LM L2CAP_LM_AUTH L2CAP_LM_ENCRYPT L2CAP_LM_MASTER L2CAP_LM_RELIABLE \
     L2CAP_LM_SECURE L2CAP_LM_TRUSTED MSG_CMSG_CLOEXEC MSG_CONFIRM MSG_CTRUNC MSG_DONTROUTE MSG_DONTWAIT MSG_EOR \
     MSG_ERRQUEUE MSG_FASTOPEN MSG_MORE MSG_NOSIGNAL MSG_OOB MSG_PEEK MSG_TRUNC MSG_WAITALL NETLINK_CRYPTO \
     NETLINK_DNRTMSG NETLINK_FIREWALL NETLINK_IP6_FW NETLINK_NFLOG NETLINK_ROUTE NETLINK_USERSOCK NETLINK_XFRM \
     NI_DGRAM NI_IDN NI_MAXHOST NI_MAXSERV NI_NAMEREQD NI_NOFQDN NI_NUMERICHOST NI_NUMERICSERV PACKET_BROADCAST \
     PACKET_FASTROUTE PACKET_HOST PACKET_LOOPBACK PACKET_MULTICAST PACKET_OTHERHOST PACKET_OUTGOING PF_CAN PF_PACKET \
     PF_RDS SCM_CREDENTIALS SCM_J1939_DEST_ADDR SCM_J1939_DEST_NAME SCM_J1939_ERRQUEUE SCM_J1939_PRIO SCM_RIGHTS \
     SHUT_RD SHUT_RDWR SHUT_WR SOCK_CLOEXEC SOCK_DGRAM SOCK_NONBLOCK SOCK_RAW SOCK_RDM SOCK_SEQPACKET SOCK_STREAM \
     SOL_ALG SOL_BLUETOOTH SOL_CAN_BASE SOL_CAN_RAW SOL_HCI SOL_IP SOL_L2CAP SOL_RDS SOL_RFCOMM SOL_SCO SOL_SOCKET \
     SOL_TCP SOL_TIPC SOL_UDP SOMAXCONN SO_ACCEPTCONN SO_BINDTODEVICE SO_BINDTOIFINDEX SO_BROADCAST SO_DEBUG \
     SO_DOMAIN SO_DONTROUTE SO_ERROR SO_INCOMING_CPU SO_J1939_ERRQUEUE SO_J1939_FILTER SO_J1939_PROMISC \
     SO_J1939_SEND_PRIO SO_KEEPALIVE SO_LINGER SO_MARK SO_OOBINLINE SO_ORIGINAL_DST SO_PASSCRED SO_PASSSEC \
     SO_PEERCRED SO_PEERSEC SO_PRIORITY SO_PROTOCOL SO_RCVBUF SO_RCVLOWAT SO_RCVTIMEO SO_REUSEADDR SO_REUSEPORT \
     SO_SNDBUF SO_SNDLOWAT SO_SNDTIMEO SO_TYPE SO_VM_SOCKETS_BUFFER_MAX_SIZE SO_VM_SOCKETS_BUFFER_MIN_SIZE \
     SO_VM_SOCKETS_BUFFER_SIZE SocketKind SocketType TCP_CC_INFO TCP_CONGESTION TCP_CORK TCP_DEFER_ACCEPT \
     TCP_FASTOPEN TCP_FASTOPEN_CONNECT TCP_FASTOPEN_KEY TCP_FASTOPEN_NO_COOKIE TCP_INFO TCP_INQ TCP_KEEPCNT \
     TCP_KEEPIDLE TCP_KEEPINTVL TCP_LINGER2 TCP_MAXSEG TCP_MD5SIG TCP_MD5SIG_EXT TCP_NODELAY TCP_NOTSENT_LOWAT \
     TCP_QUEUE_SEQ TCP_QUICKACK TCP_REPAIR TCP_REPAIR_OPTIONS TCP_REPAIR_QUEUE TCP_REPAIR_WINDOW TCP_SAVED_SYN \
     TCP_SAVE_SYN TCP_SYNCNT TCP_THIN_DUPACK TCP_THIN_LINEAR_TIMEOUTS TCP_TIMESTAMP TCP_TX_DELAY TCP_ULP \
     TCP_USER_TIMEOUT TCP_WINDOW_CLAMP TCP_ZEROCOPY_RECEIVE TIPC_ADDR_ID TIPC_ADDR_NAME TIPC_ADDR_NAMESEQ \
     TIPC_CFG_SRV TIPC_CLUSTER_SCOPE TIPC_CONN_TIMEOUT TIPC_CRITICAL_IMPORTANCE TIPC_DEST_DROPPABLE \
     TIPC_HIGH_IMPORTANCE TIPC_IMPORTANCE TIPC_LOW_IMPORTANCE TIPC_MEDIUM_IMPORTANCE TIPC_NODE_SCOPE TIPC_PUBLISHED \
     TIPC_SRC_DROPPABLE TIPC_SUBSCR_TIMEOUT TIPC_SUB_CANCEL TIPC_SUB_PORTS TIPC_SUB_SERVICE TIPC_TOP_SRV \
     TIPC_WAIT_FOREVER TIPC_WITHDRAWN TIPC_ZONE_SCOPE UDPLITE_RECV_CSCOV UDPLITE_SEND_CSCOV VMADDR_CID_ANY \
     VMADDR_CID_HOST VMADDR_CID_LOCAL VMADDR_PORT_ANY VM_SOCKETS_INVALID_VERSION close create_connection \
     create_server dup error fromfd gaierror getaddrinfo getdefaulttimeout getfqdn gethostbyaddr gethostbyname \
     gethostbyname_ex gethostname getnameinfo getprotobyname getservbyname getservbyport has_dualstack_ipv6 has_ipv6 \
     herror htonl htons if_indextoname if_nameindex if_nametoindex inet_aton inet_ntoa inet_ntop inet_pton ntohl \
     ntohs recv_fds send_fds setdefaulttimeout sethostname socket socketpair timeout"),
    ("socketserver", "\
     BaseRequestHandler BaseServer DatagramRequestHandler ForkingMixIn ForkingTCPServer ForkingUDPServer \
     ForkingUnixDatagramServer ForkingUnixStreamServer StreamRequestHandler TCPServer ThreadingMixIn \
     ThreadingTCPServer ThreadingUDPServer ThreadingUnixDatagramServer ThreadingUnixStreamServer UDPServer \
     UnixDatagramServer UnixStreamServer"),
    ("sqlite3", "\
     Binary Blob Connection Cursor DataError DatabaseError Date DateFromTicks Error IntegrityError InterfaceError \
     InternalError LEGACY_TRANSACTION_CONTROL NotSupportedError OperationalError PARSE_COLNAMES PARSE_DECLTYPES \
     PrepareProtocol ProgrammingError Row SQLITE_ABORT SQLITE_ABORT_ROLLBACK SQLITE_ALTER_TABLE SQLITE_ANALYZE \
     SQLITE_ATTACH SQLITE_AUTH SQLITE_AUTH_USER SQLITE_BUSY SQLITE_BUSY_RECOVERY SQLITE_BUSY_SNAPSHOT \
     SQLITE_BUSY_TIMEOUT SQLITE_CANTOPEN SQLITE_CANTOPEN_CONVPATH SQLITE_CANTOPEN_DIRTYWAL SQLITE_CANTOPEN_FULLPATH \
     SQLITE_CANTOPEN_ISDIR SQLITE_CANTOPEN_NOTEMPDIR SQLITE_CANTOPEN_SYMLINK SQLITE_CONSTRAINT \
     SQLITE_CONSTRAINT_CHECK SQLITE_CONSTRAINT_COMMITHOOK SQLITE_CONSTRAINT_FOREIGNKEY SQLITE_CONSTRAINT_FUNCTION \
     SQLITE_CONSTRAINT_NOTNULL SQLITE_CONSTRAINT_PINNED SQLITE_CONSTRAINT_PRIMARYKEY SQLITE_CONSTRAINT_ROWID \
     SQLITE_CONSTRAINT_TRIGGER SQLITE_CONSTRAINT_UNIQUE SQLITE_CONSTRAINT_VTAB SQLITE_CORRUPT SQLITE_CORRUPT_INDEX \
     SQLITE_CORRUPT_SEQUENCE SQLITE_CORRUPT_VTAB SQLITE_CREATE_INDEX SQLITE_CREATE_TABLE SQLITE_CREATE_TEMP_INDEX \
     SQLITE_CREATE_TEMP_TABLE SQLITE_CREATE_TEMP_TRIGGER SQLITE_CREATE_TEMP_VIEW SQLITE_CREATE_TRIGGER \
     SQLITE_CREATE_VIEW SQLITE_CREATE_VTABLE SQLITE_DBCONFIG_DEFENSIVE SQLITE_DBCONFIG_DQS_DDL \
     SQLITE_DBCONFIG_DQS_DML SQLITE_DBCONFIG_ENABLE_FKEY SQLITE_DBCONFIG_ENABLE_FTS3_TOKENIZER \
     SQLITE_DBCONFIG_ENABLE_LOAD_EXTENSION SQLITE_DBCONFIG_ENABLE_QPSG SQLITE_DBCONFIG_ENABLE_TRIGGER \
     SQLITE_DBCONFIG_ENABLE_VIEW SQLITE_DBCONFIG_LEGACY_ALTER_TABLE SQLITE_DBCONFIG_LEGACY_FILE_FORMAT \
     SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE SQLITE_DBCONFIG_RESET_DATABASE SQLITE_DBCONFIG_TRIGGER_EQP \
     SQLITE_DBCONFIG_TRUSTED_SCHEMA SQLITE_DBCONFIG_WRITABLE_SCHEMA SQLITE_DELETE SQLITE_DENY SQLITE_DETACH \
     SQLITE_DONE SQLITE_DROP_INDEX SQLITE_DROP_TABLE SQLITE_DROP_TEMP_INDEX SQLITE_DROP_TEMP_TABLE \
     SQLITE_DROP_TEMP_TRIGGER SQLITE_DROP_TEMP_VIEW SQLITE_DROP_TRIGGER SQLITE_DROP_VIEW SQLITE_DROP_VTABLE \
     SQLITE_EMPTY SQLITE_ERROR SQLITE_ERROR_MISSING_COLLSEQ SQLITE_ERROR_RETRY SQLITE_ERROR_SNAPSHOT SQLITE_FORMAT \
     SQLITE_FULL SQLITE_FUNCTION SQLITE_IGNORE SQLITE_INSERT SQLITE_INTERNAL SQLITE_INTERRUPT SQLITE_IOERR \
     SQLITE_IOERR_ACCESS SQLITE_IOERR_AUTH SQLITE_IOERR_BEGIN_ATOMIC SQLITE_IOERR_BLOCKED \
     SQLITE_IOERR_CHECKRESERVEDLOCK SQLITE_IOERR_CLOSE SQLITE_IOERR_COMMIT_ATOMIC SQLITE_IOERR_CONVPATH \
     SQLITE_IOERR_CORRUPTFS SQLITE_IOERR_DATA SQLITE_IOERR_DELETE SQLITE_IOERR_DELETE_NOENT SQLITE_IOERR_DIR_CLOSE \
     SQLITE_IOERR_DIR_FSYNC SQLITE_IOERR_FSTAT SQLITE_IOERR_FSYNC SQLITE_IOERR_GETTEMPPATH SQLITE_IOERR_LOCK \
     SQLITE_IOERR_MMAP SQLITE_IOERR_NOMEM SQLITE_IOERR_RDLOCK SQLITE_IOERR_READ SQLITE_IOERR_ROLLBACK_ATOMIC \
     SQLITE_IOERR_SEEK SQLITE_IOERR_SHMLOCK SQLITE_IOERR_SHMMAP SQLITE_IOERR_SHMOPEN SQLITE_IOERR_SHMSIZE \
     SQLITE_IOERR_SHORT_READ SQLITE_IOERR_TRUNCATE SQLITE_IOERR_UNLOCK SQLITE_IOERR_VNODE SQLITE_IOERR_WRITE \
     SQLITE_LIMIT_ATTACHED SQLITE_LIMIT_COLUMN SQLITE_LIMIT_COMPOUND_SELECT SQLITE_LIMIT_EXPR_DEPTH \
     SQLITE_LIMIT_FUNCTION_ARG SQLITE_LIMIT_LENGTH SQLITE_LIMIT_LIKE_PATTERN_LENGTH SQLITE_LIMIT_SQL_LENGTH \
     SQLITE_LIMIT_TRIGGER_DEPTH SQLITE_LIMIT_VARIABLE_NUMBER SQLITE_LIMIT_VDBE_OP SQLITE_LIMIT_WORKER_THREADS \
     SQLITE_LOCKED SQLITE_LOCKED_SHAREDCACHE SQLITE_LOCKED_VTAB SQLITE_MISMATCH SQLITE_MISUSE SQLITE_NOLFS \
     SQLITE_NOMEM SQLITE_NOTADB SQLITE_NOTFOUND SQLITE_NOTICE SQLITE_NOTICE_RECOVER_ROLLBACK \
     SQLITE_NOTICE_RECOVER_WAL SQLITE_OK SQLITE_OK_LOAD_PERMANENTLY SQLITE_OK_SYMLINK SQLITE_PERM SQLITE_PRAGMA \
     SQLITE_PROTOCOL SQLITE_RANGE SQLITE_READ SQLITE_READONLY SQLITE_READONLY_CANTINIT SQLITE_READONLY_CANTLOCK \
     SQLITE_READONLY_DBMOVED SQLITE_READONLY_DIRECTORY SQLITE_READONLY_RECOVERY SQLITE_READONLY_ROLLBACK \
     SQLITE_RECURSIVE SQLITE_REINDEX SQLITE_ROW SQLITE_SAVEPOINT SQLITE_SCHEMA SQLITE_SELECT SQLITE_TOOBIG \
     SQLITE_TRANSACTION SQLITE_UPDATE SQLITE_WARNING SQLITE_WARNING_AUTOINDEX Time TimeFromTicks Timestamp \
     TimestampFromTicks Warning adapt adapters apilevel collections complete_statement connect converters datetime \
     dbapi2 enable_callback_tracebacks paramstyle register_adapter register_converter sqlite_version \
     sqlite_version_info threadsafety time"),
    ("sqlite3.dbapi2", "\
     Binary Blob Connection Cursor DataError DatabaseError Date DateFromTicks Error IntegrityError InterfaceError \
     InternalError LEGACY_TRANSACTION_CONTROL NotSupportedError OperationalError PARSE_COLNAMES PARSE_DECLTYPES \
     PrepareProtocol ProgrammingError Row SQLITE_ABORT SQLITE_ABORT_ROLLBACK SQLITE_ALTER_TABLE SQLITE_ANALYZE \
     SQLITE_ATTACH SQLITE_AUTH SQLITE_AUTH_USER SQLITE_BUSY SQLITE_BUSY_RECOVERY SQLITE_BUSY_SNAPSHOT \
     SQLITE_BUSY_TIMEOUT SQLITE_CANTOPEN SQLITE_CANTOPEN_CONVPATH SQLITE_CANTOPEN_DIRTYWAL SQLITE_CANTOPEN_FULLPATH \
     SQLITE_CANTOPEN_ISDIR SQLITE_CANTOPEN_NOTEMPDIR SQLITE_CANTOPEN_SYMLINK SQLITE_CONSTRAINT \
     SQLITE_CONSTRAINT_CHECK SQLITE_CONSTRAINT_COMMITHOOK SQLITE_CONSTRAINT_FOREIGNKEY SQLITE_CONSTRAINT_FUNCTION \
     SQLITE_CONSTRAINT_NOTNULL SQLITE_CONSTRAINT_PINNED SQLITE_CONSTRAINT_PRIMARYKEY SQLITE_CONSTRAINT_ROWID \
     SQLITE_CONSTRAINT_TRIGGER SQLITE_CONSTRAINT_UNIQUE SQLITE_CONSTRAINT_VTAB SQLITE_CORRUPT SQLITE_CORRUPT_INDEX \
     SQLITE_CORRUPT_SEQUENCE SQLITE_CORRUPT_VTAB SQLITE_CREATE_INDEX SQLITE_CREATE_TABLE SQLITE_CREATE_TEMP_INDEX \
     SQLITE_CREATE_TEMP_TABLE SQLITE_CREATE_TEMP_TRIGGER SQLITE_CREATE_TEMP_VIEW SQLITE_CREATE_TRIGGER \
     SQLITE_CREATE_VIEW SQLITE_CREATE_VTABLE SQLITE_DBCONFIG_DEFENSIVE SQLITE_DBCONFIG_DQS_DDL \
     SQLITE_DBCONFIG_DQS_DML SQLITE_DBCONFIG_ENABLE_FKEY SQLITE_DBCONFIG_ENABLE_FTS3_TOKENIZER \
     SQLITE_DBCONFIG_ENABLE_LOAD_EXTENSION SQLITE_DBCONFIG_ENABLE_QPSG SQLITE_DBCONFIG_ENABLE_TRIGGER \
     SQLITE_DBCONFIG_ENABLE_VIEW SQLITE_DBCONFIG_LEGACY_ALTER_TABLE SQLITE_DBCONFIG_LEGACY_FILE_FORMAT \
     SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE SQLITE_DBCONFIG_RESET_DATABASE SQLITE_DBCONFIG_TRIGGER_EQP \
     SQLITE_DBCONFIG_TRUSTED_SCHEMA SQLITE_DBCONFIG_WRITABLE_SCHEMA SQLITE_DELETE SQLITE_DENY SQLITE_DETACH \
     SQLITE_DONE SQLITE_DROP_INDEX SQLITE_DROP_TABLE SQLITE_DROP_TEMP_INDEX SQLITE_DROP_TEMP_TABLE \
     SQLITE_DROP_TEMP_TRIGGER SQLITE_DROP_TEMP_VIEW SQLITE_DROP_TRIGGER SQLITE_DROP_VIEW SQLITE_DROP_VTABLE \
     SQLITE_EMPTY SQLITE_ERROR SQLITE_ERROR_MISSING_COLLSEQ SQLITE_ERROR_RETRY SQLITE_ERROR_SNAPSHOT SQLITE_FORMAT \
     SQLITE_FULL SQLITE_FUNCTION SQLITE_IGNORE SQLITE_INSERT SQLITE_INTERNAL SQLITE_INTERRUPT SQLITE_IOERR \
     SQLITE_IOERR_ACCESS SQLITE_IOERR_AUTH SQLITE_IOERR_BEGIN_ATOMIC SQLITE_IOERR_BLOCKED \
     SQLITE_IOERR_CHECKRESERVEDLOCK SQLITE_IOERR_CLOSE SQLITE_IOERR_COMMIT_ATOMIC SQLITE_IOERR_CONVPATH \
     SQLITE_IOERR_CORRUPTFS SQLITE_IOERR_DATA SQLITE_IOERR_DELETE SQLITE_IOERR_DELETE_NOENT SQLITE_IOERR_DIR_CLOSE \
     SQLITE_IOERR_DIR_FSYNC SQLITE_IOERR_FSTAT SQLITE_IOERR_FSYNC SQLITE_IOERR_GETTEMPPATH SQLITE_IOERR_LOCK \
     SQLITE_IOERR_MMAP SQLITE_IOERR_NOMEM SQLITE_IOERR_RDLOCK SQLITE_IOERR_READ SQLITE_IOERR_ROLLBACK_ATOMIC \
     SQLITE_IOERR_SEEK SQLITE_IOERR_SHMLOCK SQLITE_IOERR_SHMMAP SQLITE_IOERR_SHMOPEN SQLITE_IOERR_SHMSIZE \
     SQLITE_IOERR_SHORT_READ SQLITE_IOERR_TRUNCATE SQLITE_IOERR_UNLOCK SQLITE_IOERR_VNODE SQLITE_IOERR_WRITE \
     SQLITE_LIMIT_ATTACHED SQLITE_LIMIT_COLUMN SQLITE_LIMIT_COMPOUND_SELECT SQLITE_LIMIT_EXPR_DEPTH \
     SQLITE_LIMIT_FUNCTION_ARG SQLITE_LIMIT_LENGTH SQLITE_LIMIT_LIKE_PATTERN_LENGTH SQLITE_LIMIT_SQL_LENGTH \
     SQLITE_LIMIT_TRIGGER_DEPTH SQLITE_LIMIT_VARIABLE_NUMBER SQLITE_LIMIT_VDBE_OP SQLITE_LIMIT_WORKER_THREADS \
     SQLITE_LOCKED SQLITE_LOCKED_SHAREDCACHE SQLITE_LOCKED_VTAB SQLITE_MISMATCH SQLITE_MISUSE SQLITE_NOLFS \
     SQLITE_NOMEM SQLITE_NOTADB SQLITE_NOTFOUND SQLITE_NOTICE SQLITE_NOTICE_RECOVER_ROLLBACK \
     SQLITE_NOTICE_RECOVER_WAL SQLITE_OK SQLITE_OK_LOAD_PERMANENTLY SQLITE_OK_SYMLINK SQLITE_PERM SQLITE_PRAGMA \
     SQLITE_PROTOCOL SQLITE_RANGE SQLITE_READ SQLITE_READONLY SQLITE_READONLY_CANTINIT SQLITE_READONLY_CANTLOCK \
     SQLITE_READONLY_DBMOVED SQLITE_READONLY_DIRECTORY SQLITE_READONLY_RECOVERY SQLITE_READONLY_ROLLBACK \
     SQLITE_RECURSIVE SQLITE_REINDEX SQLITE_ROW SQLITE_SAVEPOINT SQLITE_SCHEMA SQLITE_SELECT SQLITE_TOOBIG \
     SQLITE_TRANSACTION SQLITE_UPDATE SQLITE_WARNING SQLITE_WARNING_AUTOINDEX Time TimeFromTicks Timestamp \
     TimestampFromTicks Warning adapt adapters apilevel collections complete_statement connect converters datetime \
     enable_callback_tracebacks paramstyle register_adapter register_converter sqlite_version sqlite_version_info \
     threadsafety time"),
    ("sqlite3.dump", "\
    "),
    ("sre_compile", "\
     ANY ANY_ALL ASSERT ASSERT_NOT AT ATCODES ATOMIC_GROUP AT_BEGINNING AT_BEGINNING_LINE AT_BEGINNING_STRING \
     AT_BOUNDARY AT_END AT_END_LINE AT_END_STRING AT_LOCALE AT_LOC_BOUNDARY AT_LOC_NON_BOUNDARY AT_MULTILINE \
     AT_NON_BOUNDARY AT_UNICODE AT_UNI_BOUNDARY AT_UNI_NON_BOUNDARY BIGCHARSET BRANCH CATEGORY CATEGORY_DIGIT \
     CATEGORY_LINEBREAK CATEGORY_LOC_NOT_WORD CATEGORY_LOC_WORD CATEGORY_NOT_DIGIT CATEGORY_NOT_LINEBREAK \
     CATEGORY_NOT_SPACE CATEGORY_NOT_WORD CATEGORY_SPACE CATEGORY_UNI_DIGIT CATEGORY_UNI_LINEBREAK \
     CATEGORY_UNI_NOT_DIGIT CATEGORY_UNI_NOT_LINEBREAK CATEGORY_UNI_NOT_SPACE CATEGORY_UNI_NOT_WORD \
     CATEGORY_UNI_SPACE CATEGORY_UNI_WORD CATEGORY_WORD CHARSET CHCODES CH_LOCALE CH_NEGATE CH_UNICODE FAILURE \
     GROUPREF GROUPREF_EXISTS GROUPREF_IGNORE GROUPREF_LOC_IGNORE GROUPREF_UNI_IGNORE IN INFO IN_IGNORE \
     IN_LOC_IGNORE IN_UNI_IGNORE JUMP LITERAL LITERAL_IGNORE LITERAL_LOC_IGNORE LITERAL_UNI_IGNORE MAGIC MARK \
     MAXCODE MAXGROUPS MAXREPEAT MAX_REPEAT MAX_UNTIL MIN_REPEAT MIN_REPEAT_ONE MIN_UNTIL NEGATE NOT_LITERAL \
     NOT_LITERAL_IGNORE NOT_LITERAL_LOC_IGNORE NOT_LITERAL_UNI_IGNORE OPCODES OP_IGNORE OP_LOCALE_IGNORE \
     OP_UNICODE_IGNORE POSSESSIVE_REPEAT POSSESSIVE_REPEAT_ONE PatternError RANGE RANGE_UNI_IGNORE REPEAT REPEAT_ONE \
     SRE_FLAG_ASCII SRE_FLAG_DEBUG SRE_FLAG_DOTALL SRE_FLAG_IGNORECASE SRE_FLAG_LOCALE SRE_FLAG_MULTILINE \
     SRE_FLAG_UNICODE SRE_FLAG_VERBOSE SRE_INFO_CHARSET SRE_INFO_LITERAL SRE_INFO_PREFIX SUBPATTERN SUCCESS compile \
     dis error isstring warnings"),
    ("sre_constants", "\
     ANY ANY_ALL ASSERT ASSERT_NOT AT ATCODES ATOMIC_GROUP AT_BEGINNING AT_BEGINNING_LINE AT_BEGINNING_STRING \
     AT_BOUNDARY AT_END AT_END_LINE AT_END_STRING AT_LOCALE AT_LOC_BOUNDARY AT_LOC_NON_BOUNDARY AT_MULTILINE \
     AT_NON_BOUNDARY AT_UNICODE AT_UNI_BOUNDARY AT_UNI_NON_BOUNDARY BIGCHARSET BRANCH CATEGORY CATEGORY_DIGIT \
     CATEGORY_LINEBREAK CATEGORY_LOC_NOT_WORD CATEGORY_LOC_WORD CATEGORY_NOT_DIGIT CATEGORY_NOT_LINEBREAK \
     CATEGORY_NOT_SPACE CATEGORY_NOT_WORD CATEGORY_SPACE CATEGORY_UNI_DIGIT CATEGORY_UNI_LINEBREAK \
     CATEGORY_UNI_NOT_DIGIT CATEGORY_UNI_NOT_LINEBREAK CATEGORY_UNI_NOT_SPACE CATEGORY_UNI_NOT_WORD \
     CATEGORY_UNI_SPACE CATEGORY_UNI_WORD CATEGORY_WORD CHARSET CHCODES CH_LOCALE CH_NEGATE CH_UNICODE FAILURE \
     GROUPREF GROUPREF_EXISTS GROUPREF_IGNORE GROUPREF_LOC_IGNORE GROUPREF_UNI_IGNORE IN INFO IN_IGNORE \
     IN_LOC_IGNORE IN_UNI_IGNORE JUMP LITERAL LITERAL_IGNORE LITERAL_LOC_IGNORE LITERAL_UNI_IGNORE MAGIC MARK \
     MAXGROUPS MAXREPEAT MAX_REPEAT MAX_UNTIL MIN_REPEAT MIN_REPEAT_ONE MIN_UNTIL NEGATE NOT_LITERAL \
     NOT_LITERAL_IGNORE NOT_LITERAL_LOC_IGNORE NOT_LITERAL_UNI_IGNORE OPCODES OP_IGNORE OP_LOCALE_IGNORE \
     OP_UNICODE_IGNORE POSSESSIVE_REPEAT POSSESSIVE_REPEAT_ONE PatternError RANGE RANGE_UNI_IGNORE REPEAT REPEAT_ONE \
     SRE_FLAG_ASCII SRE_FLAG_DEBUG SRE_FLAG_DOTALL SRE_FLAG_IGNORECASE SRE_FLAG_LOCALE SRE_FLAG_MULTILINE \
     SRE_FLAG_UNICODE SRE_FLAG_VERBOSE SRE_INFO_CHARSET SRE_INFO_LITERAL SRE_INFO_PREFIX SUBPATTERN SUCCESS error \
     warnings"),
    ("sre_parse", "\
     ANY ANY_ALL ASCIILETTERS ASSERT ASSERT_NOT AT ATCODES ATOMIC_GROUP AT_BEGINNING AT_BEGINNING_LINE \
     AT_BEGINNING_STRING AT_BOUNDARY AT_END AT_END_LINE AT_END_STRING AT_LOCALE AT_LOC_BOUNDARY AT_LOC_NON_BOUNDARY \
     AT_MULTILINE AT_NON_BOUNDARY AT_UNICODE AT_UNI_BOUNDARY AT_UNI_NON_BOUNDARY BIGCHARSET BRANCH CATEGORIES \
     CATEGORY CATEGORY_DIGIT CATEGORY_LINEBREAK CATEGORY_LOC_NOT_WORD CATEGORY_LOC_WORD CATEGORY_NOT_DIGIT \
     CATEGORY_NOT_LINEBREAK CATEGORY_NOT_SPACE CATEGORY_NOT_WORD CATEGORY_SPACE CATEGORY_UNI_DIGIT \
     CATEGORY_UNI_LINEBREAK CATEGORY_UNI_NOT_DIGIT CATEGORY_UNI_NOT_LINEBREAK CATEGORY_UNI_NOT_SPACE \
     CATEGORY_UNI_NOT_WORD CATEGORY_UNI_SPACE CATEGORY_UNI_WORD CATEGORY_WORD CHARSET CHCODES CH_LOCALE CH_NEGATE \
     CH_UNICODE DIGITS ESCAPES FAILURE FLAGS GLOBAL_FLAGS GROUPREF GROUPREF_EXISTS GROUPREF_IGNORE \
     GROUPREF_LOC_IGNORE GROUPREF_UNI_IGNORE HEXDIGITS IN INFO IN_IGNORE IN_LOC_IGNORE IN_UNI_IGNORE JUMP LITERAL \
     LITERAL_IGNORE LITERAL_LOC_IGNORE LITERAL_UNI_IGNORE MAGIC MARK MAXGROUPS MAXREPEAT MAXWIDTH MAX_REPEAT \
     MAX_UNTIL MIN_REPEAT MIN_REPEAT_ONE MIN_UNTIL NEGATE NOT_LITERAL NOT_LITERAL_IGNORE NOT_LITERAL_LOC_IGNORE \
     NOT_LITERAL_UNI_IGNORE OCTDIGITS OPCODES OP_IGNORE OP_LOCALE_IGNORE OP_UNICODE_IGNORE POSSESSIVE_REPEAT \
     POSSESSIVE_REPEAT_ONE PatternError RANGE RANGE_UNI_IGNORE REPEAT REPEAT_CHARS REPEAT_ONE SPECIAL_CHARS \
     SRE_FLAG_ASCII SRE_FLAG_DEBUG SRE_FLAG_DOTALL SRE_FLAG_IGNORECASE SRE_FLAG_LOCALE SRE_FLAG_MULTILINE \
     SRE_FLAG_UNICODE SRE_FLAG_VERBOSE SRE_INFO_CHARSET SRE_INFO_LITERAL SRE_INFO_PREFIX SUBPATTERN SUCCESS State \
     SubPattern TYPE_FLAGS Tokenizer WHITESPACE error fix_flags parse parse_template warnings"),
    ("ssl", "\
     ALERT_DESCRIPTION_ACCESS_DENIED ALERT_DESCRIPTION_BAD_CERTIFICATE ALERT_DESCRIPTION_BAD_CERTIFICATE_HASH_VALUE \
     ALERT_DESCRIPTION_BAD_CERTIFICATE_STATUS_RESPONSE ALERT_DESCRIPTION_BAD_RECORD_MAC \
     ALERT_DESCRIPTION_CERTIFICATE_EXPIRED ALERT_DESCRIPTION_CERTIFICATE_REVOKED \
     ALERT_DESCRIPTION_CERTIFICATE_UNKNOWN ALERT_DESCRIPTION_CERTIFICATE_UNOBTAINABLE ALERT_DESCRIPTION_CLOSE_NOTIFY \
     ALERT_DESCRIPTION_DECODE_ERROR ALERT_DESCRIPTION_DECOMPRESSION_FAILURE ALERT_DESCRIPTION_DECRYPT_ERROR \
     ALERT_DESCRIPTION_HANDSHAKE_FAILURE ALERT_DESCRIPTION_ILLEGAL_PARAMETER ALERT_DESCRIPTION_INSUFFICIENT_SECURITY \
     ALERT_DESCRIPTION_INTERNAL_ERROR ALERT_DESCRIPTION_NO_RENEGOTIATION ALERT_DESCRIPTION_PROTOCOL_VERSION \
     ALERT_DESCRIPTION_RECORD_OVERFLOW ALERT_DESCRIPTION_UNEXPECTED_MESSAGE ALERT_DESCRIPTION_UNKNOWN_CA \
     ALERT_DESCRIPTION_UNKNOWN_PSK_IDENTITY ALERT_DESCRIPTION_UNRECOGNIZED_NAME \
     ALERT_DESCRIPTION_UNSUPPORTED_CERTIFICATE ALERT_DESCRIPTION_UNSUPPORTED_EXTENSION \
     ALERT_DESCRIPTION_USER_CANCELLED AlertDescription CERT_NONE CERT_OPTIONAL CERT_REQUIRED CHANNEL_BINDING_TYPES \
     CertificateError DER_cert_to_PEM_cert DefaultVerifyPaths HAS_ALPN HAS_ECDH HAS_NEVER_CHECK_COMMON_NAME HAS_NPN \
     HAS_PHA HAS_PSK HAS_SNI HAS_SSLv2 HAS_SSLv3 HAS_TLSv1 HAS_TLSv1_1 HAS_TLSv1_2 HAS_TLSv1_3 MemoryBIO \
     OPENSSL_VERSION OPENSSL_VERSION_INFO OPENSSL_VERSION_NUMBER OP_ALL OP_CIPHER_SERVER_PREFERENCE OP_ENABLE_KTLS \
     OP_ENABLE_MIDDLEBOX_COMPAT OP_IGNORE_UNEXPECTED_EOF OP_LEGACY_SERVER_CONNECT OP_NO_COMPRESSION \
     OP_NO_RENEGOTIATION OP_NO_SSLv2 OP_NO_SSLv3 OP_NO_TICKET OP_NO_TLSv1 OP_NO_TLSv1_1 OP_NO_TLSv1_2 OP_NO_TLSv1_3 \
     OP_SINGLE_DH_USE OP_SINGLE_ECDH_USE Options PEM_FOOTER PEM_HEADER PEM_cert_to_DER_cert PROTOCOL_SSLv23 \
     PROTOCOL_TLS PROTOCOL_TLS_CLIENT PROTOCOL_TLS_SERVER PROTOCOL_TLSv1 PROTOCOL_TLSv1_1 PROTOCOL_TLSv1_2 Purpose \
     RAND_add RAND_bytes RAND_status SOCK_STREAM SOL_SOCKET SO_TYPE SSLCertVerificationError SSLContext SSLEOFError \
     SSLError SSLErrorNumber SSLObject SSLSession SSLSocket SSLSyscallError SSLWantReadError SSLWantWriteError \
     SSLZeroReturnError SSL_ERROR_EOF SSL_ERROR_INVALID_ERROR_CODE SSL_ERROR_SSL SSL_ERROR_SYSCALL \
     SSL_ERROR_WANT_CONNECT SSL_ERROR_WANT_READ SSL_ERROR_WANT_WRITE SSL_ERROR_WANT_X509_LOOKUP \
     SSL_ERROR_ZERO_RETURN TLSVersion VERIFY_ALLOW_PROXY_CERTS VERIFY_CRL_CHECK_CHAIN VERIFY_CRL_CHECK_LEAF \
     VERIFY_DEFAULT VERIFY_X509_PARTIAL_CHAIN VERIFY_X509_STRICT VERIFY_X509_TRUSTED_FIRST VerifyFlags VerifyMode \
     base64 cert_time_to_seconds create_connection create_default_context errno get_default_verify_paths \
     get_protocol_name get_server_certificate namedtuple os socket socket_error sys warnings"),
    ("stat", "\
     FILE_ATTRIBUTE_ARCHIVE FILE_ATTRIBUTE_COMPRESSED FILE_ATTRIBUTE_DEVICE FILE_ATTRIBUTE_DIRECTORY \
     FILE_ATTRIBUTE_ENCRYPTED FILE_ATTRIBUTE_HIDDEN FILE_ATTRIBUTE_INTEGRITY_STREAM FILE_ATTRIBUTE_NORMAL \
     FILE_ATTRIBUTE_NOT_CONTENT_INDEXED FILE_ATTRIBUTE_NO_SCRUB_DATA FILE_ATTRIBUTE_OFFLINE FILE_ATTRIBUTE_READONLY \
     FILE_ATTRIBUTE_REPARSE_POINT FILE_ATTRIBUTE_SPARSE_FILE FILE_ATTRIBUTE_SYSTEM FILE_ATTRIBUTE_TEMPORARY \
     FILE_ATTRIBUTE_VIRTUAL SF_APPEND SF_ARCHIVED SF_DATALESS SF_FIRMLINK SF_IMMUTABLE SF_NOUNLINK SF_RESTRICTED \
     SF_SETTABLE SF_SNAPSHOT ST_ATIME ST_CTIME ST_DEV ST_GID ST_INO ST_MODE ST_MTIME ST_NLINK ST_SIZE ST_UID S_ENFMT \
     S_IEXEC S_IFBLK S_IFCHR S_IFDIR S_IFDOOR S_IFIFO S_IFLNK S_IFMT S_IFPORT S_IFREG S_IFSOCK S_IFWHT S_IMODE \
     S_IREAD S_IRGRP S_IROTH S_IRUSR S_IRWXG S_IRWXO S_IRWXU S_ISBLK S_ISCHR S_ISDIR S_ISDOOR S_ISFIFO S_ISGID \
     S_ISLNK S_ISPORT S_ISREG S_ISSOCK S_ISUID S_ISVTX S_ISWHT S_IWGRP S_IWOTH S_IWRITE S_IWUSR S_IXGRP S_IXOTH \
     S_IXUSR UF_APPEND UF_COMPRESSED UF_DATAVAULT UF_HIDDEN UF_IMMUTABLE UF_NODUMP UF_NOUNLINK UF_OPAQUE UF_SETTABLE \
     UF_TRACKED filemode"),
    ("statistics", "\
     NormalDist StatisticsError correlation covariance fmean geometric_mean harmonic_mean kde kde_random \
     linear_regression mean median median_grouped median_high median_low mode multimode pstdev pvariance quantiles \
     stdev variance"),
    ("string", "\
     Formatter Template ascii_letters ascii_lowercase ascii_uppercase capwords digits hexdigits octdigits printable \
     punctuation whitespace"),
    ("string.templatelib", "\
     Interpolation Template convert"),
    ("stringprep", "\
     b1_set b3_exceptions c22_specials c6_set c7_set c8_set c9_set in_table_a1 in_table_b1 in_table_c11 \
     in_table_c11_c12 in_table_c12 in_table_c21 in_table_c21_c22 in_table_c22 in_table_c3 in_table_c4 in_table_c5 \
     in_table_c6 in_table_c7 in_table_c8 in_table_c9 in_table_d1 in_table_d2 map_table_b2 map_table_b3 unicodedata"),
    ("struct", "\
     Struct calcsize error iter_unpack pack pack_into unpack unpack_from"),
    ("subprocess", "\
     CalledProcessError CompletedProcess DEVNULL PIPE Popen STDOUT SubprocessError TimeoutExpired call check_call \
     check_output getoutput getstatusoutput run"),
    ("symtable", "\
     Class Function Symbol SymbolTable SymbolTableType symtable"),
    ("sys", "\
     abiflags activate_stack_trampoline addaudithook api_version argv audit base_exec_prefix base_prefix \
     breakpointhook builtin_module_names byteorder call_tracing copyright deactivate_stack_trampoline displayhook \
     dont_write_bytecode exc_info excepthook exception exec_prefix executable exit flags float_info float_repr_style \
     get_asyncgen_hooks get_coroutine_origin_tracking_depth get_int_max_str_digits getallocatedblocks \
     getdefaultencoding getdlopenflags getfilesystemencodeerrors getfilesystemencoding getprofile getrecursionlimit \
     getrefcount getsizeof getswitchinterval gettrace getunicodeinternedsize hash_info hexversion implementation \
     int_info intern is_finalizing is_remote_debug_enabled is_stack_trampoline_active maxsize maxunicode meta_path \
     modules monitoring orig_argv path path_hooks path_importer_cache platform platlibdir prefix pycache_prefix \
     remote_exec set_asyncgen_hooks set_coroutine_origin_tracking_depth set_int_max_str_digits setdlopenflags \
     setprofile setrecursionlimit setswitchinterval settrace stderr stdin stdlib_module_names stdout thread_info \
     unraisablehook version version_info warnoptions"),
    ("sysconfig", "\
     get_config_h_filename get_config_var get_config_vars get_makefile_filename get_path get_path_names get_paths \
     get_platform get_python_version get_scheme_names parse_config_h"),
    ("syslog", "\
     LOG_ALERT LOG_AUTH LOG_AUTHPRIV LOG_CONS LOG_CRIT LOG_CRON LOG_DAEMON LOG_DEBUG LOG_EMERG LOG_ERR LOG_FTP \
     LOG_INFO LOG_KERN LOG_LOCAL0 LOG_LOCAL1 LOG_LOCAL2 LOG_LOCAL3 LOG_LOCAL4 LOG_LOCAL5 LOG_LOCAL6 LOG_LOCAL7 \
     LOG_LPR LOG_MAIL LOG_MASK LOG_NDELAY LOG_NEWS LOG_NOTICE LOG_NOWAIT LOG_ODELAY LOG_PERROR LOG_PID LOG_SYSLOG \
     LOG_UPTO LOG_USER LOG_UUCP LOG_WARNING closelog openlog setlogmask syslog"),
    ("tabnanny", "\
     NannyNag check process_tokens"),
    ("tarfile", "\
     AbsoluteLinkError AbsolutePathError CompressionError DEFAULT_FORMAT ENCODING ExtractError FilterError \
     GNU_FORMAT HeaderError LinkFallbackError LinkOutsideDestinationError OutsideDestinationError PAX_FORMAT \
     ReadError SpecialFileError StreamError TarError TarFile TarInfo USTAR_FORMAT data_filter fully_trusted_filter \
     is_tarfile open tar_filter"),
    ("tempfile", "\
     NamedTemporaryFile SpooledTemporaryFile TMP_MAX TemporaryDirectory TemporaryFile gettempdir gettempdirb \
     gettempprefix gettempprefixb mkdtemp mkstemp mktemp tempdir"),
    ("termios", "\
     B0 B1000000 B110 B115200 B1152000 B1200 B134 B14400 B150 B1500000 B1800 B19200 B200 B2000000 B230400 B2400 \
     B2500000 B28800 B300 B3000000 B3500000 B38400 B4000000 B460800 B4800 B50 B500000 B57600 B576000 B600 B7200 B75 \
     B76800 B921600 B9600 BRKINT BS0 BS1 BSDLY CBAUD CBAUDEX CDSUSP CEOF CEOL CEOT CERASE CFLUSH CIBAUD CINTR CKILL \
     CLNEXT CLOCAL CQUIT CR0 CR1 CR2 CR3 CRDLY CREAD CRPRNT CRTSCTS CS5 CS6 CS7 CS8 CSIZE CSTART CSTOP CSTOPB CSUSP \
     CWERASE ECHO ECHOCTL ECHOE ECHOK ECHOKE ECHONL ECHOPRT EXTA EXTB EXTPROC FF0 FF1 FFDLY FIOASYNC FIOCLEX FIONBIO \
     FIONCLEX FIONREAD FLUSHO HUPCL IBSHIFT ICANON ICRNL IEXTEN IGNBRK IGNCR IGNPAR IMAXBEL INLCR INPCK IOCSIZE_MASK \
     IOCSIZE_SHIFT ISIG ISTRIP IUCLC IUTF8 IXANY IXOFF IXON NCCS NL0 NL1 NLDLY NOFLSH N_MOUSE N_PPP N_SLIP N_STRIP \
     N_TTY OCRNL OFDEL OFILL OLCUC ONLCR ONLRET ONOCR OPOST PARENB PARMRK PARODD PENDIN TAB0 TAB1 TAB2 TAB3 TABDLY \
     TCFLSH TCGETS TCIFLUSH TCIOFF TCIOFLUSH TCION TCOFLUSH TCOOFF TCOON TCSADRAIN TCSAFLUSH TCSANOW TCSBRK TCSBRKP \
     TCSETS TCSETSF TCSETSW TCXONC TIOCCONS TIOCEXCL TIOCGETD TIOCGICOUNT TIOCGLCKTRMIOS TIOCGPGRP TIOCGSERIAL \
     TIOCGSOFTCAR TIOCGWINSZ TIOCINQ TIOCLINUX TIOCMBIC TIOCMBIS TIOCMGET TIOCMIWAIT TIOCMSET TIOCM_CAR TIOCM_CD \
     TIOCM_CTS TIOCM_DSR TIOCM_DTR TIOCM_LE TIOCM_RI TIOCM_RNG TIOCM_RTS TIOCM_SR TIOCM_ST TIOCNOTTY TIOCNXCL \
     TIOCOUTQ TIOCPKT TIOCPKT_DATA TIOCPKT_DOSTOP TIOCPKT_FLUSHREAD TIOCPKT_FLUSHWRITE TIOCPKT_NOSTOP TIOCPKT_START \
     TIOCPKT_STOP TIOCSCTTY TIOCSERCONFIG TIOCSERGETLSR TIOCSERGETMULTI TIOCSERGSTRUCT TIOCSERGWILD TIOCSERSETMULTI \
     TIOCSERSWILD TIOCSER_TEMT TIOCSETD TIOCSLCKTRMIOS TIOCSPGRP TIOCSSERIAL TIOCSSOFTCAR TIOCSTI TIOCSWINSZ TOSTOP \
     VDISCARD VEOF VEOL VEOL2 VERASE VINTR VKILL VLNEXT VMIN VQUIT VREPRINT VSTART VSTOP VSUSP VSWTC VSWTCH VT0 VT1 \
     VTDLY VTIME VWERASE XCASE XTABS error tcdrain tcflow tcflush tcgetattr tcgetwinsize tcsendbreak tcsetattr \
     tcsetwinsize"),
    ("textwrap", "\
     TextWrapper dedent fill indent shorten wrap"),
    ("threading", "\
     Barrier BoundedSemaphore BrokenBarrierError Condition Event ExceptHookArgs Lock RLock Semaphore TIMEOUT_MAX \
     Thread ThreadError Timer active_count current_thread enumerate excepthook get_ident get_native_id getprofile \
     gettrace local main_thread setprofile setprofile_all_threads settrace settrace_all_threads stack_size"),
    ("time", "\
     CLOCK_BOOTTIME CLOCK_MONOTONIC CLOCK_MONOTONIC_RAW CLOCK_PROCESS_CPUTIME_ID CLOCK_REALTIME CLOCK_TAI \
     CLOCK_THREAD_CPUTIME_ID altzone asctime clock_getres clock_gettime clock_gettime_ns clock_settime \
     clock_settime_ns ctime daylight get_clock_info gmtime localtime mktime monotonic monotonic_ns perf_counter \
     perf_counter_ns process_time process_time_ns pthread_getcpuclockid sleep strftime strptime struct_time \
     thread_time thread_time_ns time time_ns timezone tzname tzset"),
    ("timeit", "\
     Timer default_timer repeat timeit"),
    ("tkinter", "\
     ACTIVE ALL ANCHOR ARC BASELINE BEVEL BOTH BOTTOM BROWSE BUTT BaseWidget BitmapImage BooleanVar Button CASCADE \
     CENTER CHAR CHECKBUTTON CHORD COMMAND CURRENT CallWrapper Canvas Checkbutton DISABLED DOTBOX DoubleVar E END EW \
     EXCEPTION EXTENDED Entry Event EventType FALSE FIRST FLAT Frame GROOVE Grid HIDDEN HORIZONTAL INSERT INSIDE \
     Image IntVar LAST LEFT Label LabelFrame Listbox MITER MOVETO MULTIPLE Menu Menubutton Message Misc N NE NO NONE \
     NORMAL NS NSEW NUMERIC NW NoDefaultRoot OFF ON OUTSIDE OptionMenu PAGES PIESLICE PROJECTING Pack PanedWindow \
     PhotoImage Place RADIOBUTTON RAISED READABLE RIDGE RIGHT ROUND Radiobutton S SCROLL SE SEL SEL_FIRST SEL_LAST \
     SEPARATOR SINGLE SOLID SUNKEN SW Scale Scrollbar Spinbox StringVar TOP TRUE Tcl TclError TclVersion Text Tk \
     TkVersion Toplevel UNDERLINE UNITS VERTICAL Variable W WORD WRITABLE Widget Wm X XView Y YES YView getboolean \
     getdouble getint image_names image_types mainloop"),
    ("tkinter.colorchooser", "\
     Chooser askcolor"),
    ("tkinter.commondialog", "\
     Dialog"),
    ("tkinter.constants", "\
     ACTIVE ALL ANCHOR ARC BASELINE BEVEL BOTH BOTTOM BROWSE BUTT CASCADE CENTER CHAR CHECKBUTTON CHORD COMMAND \
     CURRENT DISABLED DOTBOX E END EW EXTENDED FALSE FIRST FLAT GROOVE HIDDEN HORIZONTAL INSERT INSIDE LAST LEFT \
     MITER MOVETO MULTIPLE N NE NO NONE NORMAL NS NSEW NUMERIC NW OFF ON OUTSIDE PAGES PIESLICE PROJECTING \
     RADIOBUTTON RAISED RIDGE RIGHT ROUND S SCROLL SE SEL SEL_FIRST SEL_LAST SEPARATOR SINGLE SOLID SUNKEN SW TOP \
     TRUE UNDERLINE UNITS VERTICAL W WORD X Y YES"),
    ("tkinter.dialog", "\
     Dialog"),
    ("tkinter.dnd", "\
     DndHandler dnd_start"),
    ("tkinter.filedialog", "\
     Directory FileDialog LoadFileDialog Open SaveAs SaveFileDialog askdirectory askopenfile askopenfilename \
     askopenfilenames askopenfiles asksaveasfile asksaveasfilename"),
    ("tkinter.font", "\
     BOLD Font ITALIC NORMAL ROMAN families names nametofont"),
    ("tkinter.messagebox", "\
     askokcancel askquestion askretrycancel askyesno askyesnocancel showerror showinfo showwarning"),
    ("tkinter.scrolledtext", "\
     ScrolledText"),
    ("tkinter.simpledialog", "\
     ACTIVE ALL ANCHOR ARC BASELINE BEVEL BOTH BOTTOM BROWSE BUTT BaseWidget BitmapImage BooleanVar Button CASCADE \
     CENTER CHAR CHECKBUTTON CHORD COMMAND CURRENT CallWrapper Canvas Checkbutton DISABLED DOTBOX Dialog DoubleVar E \
     END EW EXCEPTION EXTENDED Entry Event EventType FALSE FIRST FLAT Frame GROOVE Grid HIDDEN HORIZONTAL INSERT \
     INSIDE Image IntVar LAST LEFT Label LabelFrame Listbox MITER MOVETO MULTIPLE Menu Menubutton Message Misc N NE \
     NO NONE NORMAL NS NSEW NUMERIC NW NoDefaultRoot OFF ON OUTSIDE OptionMenu PAGES PIESLICE PROJECTING Pack \
     PanedWindow PhotoImage Place RADIOBUTTON RAISED READABLE RIDGE RIGHT ROUND Radiobutton S SCROLL SE SEL \
     SEL_FIRST SEL_LAST SEPARATOR SINGLE SOLID SUNKEN SW Scale Scrollbar SimpleDialog Spinbox StringVar TOP TRUE Tcl \
     TclError TclVersion Text Tk TkVersion Toplevel UNDERLINE UNITS VERTICAL Variable W WORD WRITABLE Widget Wm X \
     XView Y YES YView askfloat askinteger askstring getboolean getdouble getint image_names image_types mainloop \
     messagebox"),
    ("tkinter.ttk", "\
     Button Checkbutton Combobox Entry Frame Label LabelFrame LabeledScale Labelframe Menubutton Notebook OptionMenu \
     PanedWindow Panedwindow Progressbar Radiobutton Scale Scrollbar Separator Sizegrip Spinbox Style Treeview \
     setup_master tclobjs_to_py"),
    ("token", "\
     AMPER AMPEREQUAL AT ATEQUAL CIRCUMFLEX CIRCUMFLEXEQUAL COLON COLONEQUAL COMMA COMMENT DEDENT DOT DOUBLESLASH \
     DOUBLESLASHEQUAL DOUBLESTAR DOUBLESTAREQUAL ELLIPSIS ENCODING ENDMARKER EQEQUAL EQUAL ERRORTOKEN \
     EXACT_TOKEN_TYPES EXCLAMATION FSTRING_END FSTRING_MIDDLE FSTRING_START GREATER GREATEREQUAL INDENT ISEOF \
     ISNONTERMINAL ISTERMINAL LBRACE LEFTSHIFT LEFTSHIFTEQUAL LESS LESSEQUAL LPAR LSQB MINEQUAL MINUS NAME NEWLINE \
     NL NOTEQUAL NT_OFFSET NUMBER N_TOKENS OP PERCENT PERCENTEQUAL PLUS PLUSEQUAL RARROW RBRACE RIGHTSHIFT \
     RIGHTSHIFTEQUAL RPAR RSQB SEMI SLASH SLASHEQUAL SOFT_KEYWORD STAR STAREQUAL STRING TILDE TSTRING_END \
     TSTRING_MIDDLE TSTRING_START TYPE_COMMENT TYPE_IGNORE VBAR VBAREQUAL tok_name"),
    ("tokenize", "\
     AMPER AMPEREQUAL AT ATEQUAL CIRCUMFLEX CIRCUMFLEXEQUAL COLON COLONEQUAL COMMA COMMENT DEDENT DOT DOUBLESLASH \
     DOUBLESLASHEQUAL DOUBLESTAR DOUBLESTAREQUAL ELLIPSIS ENCODING ENDMARKER EQEQUAL EQUAL ERRORTOKEN \
     EXACT_TOKEN_TYPES EXCLAMATION FSTRING_END FSTRING_MIDDLE FSTRING_START GREATER GREATEREQUAL INDENT ISEOF \
     ISNONTERMINAL ISTERMINAL LBRACE LEFTSHIFT LEFTSHIFTEQUAL LESS LESSEQUAL LPAR LSQB MINEQUAL MINUS NAME NEWLINE \
     NL NOTEQUAL NT_OFFSET NUMBER N_TOKENS OP PERCENT PERCENTEQUAL PLUS PLUSEQUAL RARROW RBRACE RIGHTSHIFT \
     RIGHTSHIFTEQUAL RPAR RSQB SEMI SLASH SLASHEQUAL SOFT_KEYWORD STAR STAREQUAL STRING TILDE TSTRING_END \
     TSTRING_MIDDLE TSTRING_START TYPE_COMMENT TYPE_IGNORE TokenError TokenInfo VBAR VBAREQUAL detect_encoding \
     generate_tokens open tok_name tokenize untokenize"),
    ("tomllib", "\
     TOMLDecodeError load loads"),
    ("trace", "\
     CoverageResults Trace"),
    ("traceback", "\
     FrameSummary StackSummary TracebackException clear_frames extract_stack extract_tb format_exc format_exception \
     format_exception_only format_list format_stack format_tb print_exc print_exception print_last print_list \
     print_stack print_tb walk_stack walk_tb"),
    ("tracemalloc", "\
     BaseFilter DomainFilter Filter Frame Iterable Sequence Snapshot Statistic StatisticDiff Trace Traceback \
     clear_traces fnmatch get_object_traceback get_traceback_limit get_traced_memory get_tracemalloc_memory \
     is_tracing linecache os pickle reset_peak start stop take_snapshot total_ordering"),
    ("tty", "\
     cfmakecbreak cfmakeraw setcbreak setraw"),
    ("turtle", "\
     Pen RawPen RawTurtle Screen ScrolledCanvas Shape Terminator Turtle TurtleScreen Vec2D addshape back backward \
     begin_fill begin_poly bgcolor bgpic bk bye circle clear clearscreen clearstamp clearstamps clone color \
     colormode degrees delay distance done dot down end_fill end_poly exitonclick fd fill fillcolor filling forward \
     get_poly get_shapepoly getcanvas getpen getscreen getshapes getturtle goto heading hideturtle home ht isdown \
     isvisible left listen lt mainloop mode no_animation numinput onclick ondrag onkey onkeypress onkeyrelease \
     onrelease onscreenclick ontimer pd pen pencolor pendown pensize penup poly pos position pu radians \
     register_shape reset resetscreen resizemode right rt save screensize seth setheading setpos setposition \
     setundobuffer setup setworldcoordinates setx sety shape shapesize shapetransform shearfactor showturtle speed \
     st stamp teleport textinput tilt tiltangle title towards tracer turtles turtlesize undo undobufferentries up \
     update width window_height window_width write write_docstringdict xcor ycor"),
    ("types", "\
     AsyncGeneratorType BuiltinFunctionType BuiltinMethodType CapsuleType CellType ClassMethodDescriptorType \
     CodeType CoroutineType DynamicClassAttribute EllipsisType FrameType FunctionType GeneratorType GenericAlias \
     GetSetDescriptorType LambdaType MappingProxyType MemberDescriptorType MethodDescriptorType MethodType \
     MethodWrapperType ModuleType NoneType NotImplementedType SimpleNamespace TracebackType UnionType \
     WrapperDescriptorType coroutine get_original_bases new_class prepare_class resolve_bases"),
    ("typing", "\
     AbstractSet Annotated Any AnyStr AsyncContextManager AsyncGenerator AsyncIterable AsyncIterator Awaitable \
     BinaryIO ByteString Callable ChainMap ClassVar Collection Concatenate Container ContextManager Coroutine \
     Counter DefaultDict Deque Dict Final ForwardRef FrozenSet Generator Generic Hashable IO ItemsView Iterable \
     Iterator KeysView List Literal LiteralString Mapping MappingView Match MutableMapping MutableSequence \
     MutableSet NamedTuple Never NewType NoDefault NoReturn NotRequired Optional OrderedDict ParamSpec ParamSpecArgs \
     ParamSpecKwargs Pattern Protocol ReadOnly Required Reversible Self Sequence Set Sized SupportsAbs SupportsBytes \
     SupportsComplex SupportsFloat SupportsIndex SupportsInt SupportsRound TYPE_CHECKING Text TextIO Tuple Type \
     TypeAlias TypeAliasType TypeGuard TypeIs TypeVar TypeVarTuple TypedDict Union Unpack ValuesView assert_never \
     assert_type cast clear_overloads dataclass_transform evaluate_forward_ref final get_args get_origin \
     get_overloads get_protocol_members get_type_hints is_protocol is_typeddict no_type_check \
     no_type_check_decorator overload override reveal_type runtime_checkable"),
    ("unicodedata", "\
     UCD bidirectional category combining decimal decomposition digit east_asian_width is_normalized lookup mirrored \
     name normalize numeric ucd_3_2_0 unidata_version"),
    ("unittest", "\
     FunctionTestCase IsolatedAsyncioTestCase SkipTest TestCase TestLoader TestResult TestSuite TextTestResult \
     TextTestRunner addModuleCleanup defaultTestLoader doModuleCleanups enterModuleContext expectedFailure \
     installHandler main registerResult removeHandler removeResult skip skipIf skipUnless"),
    ("unittest.async_case", "\
     IsolatedAsyncioTestCase TestCase asyncio contextvars inspect warnings"),
    ("unittest.case", "\
     DIFF_OMITTED FunctionTestCase SkipTest TestCase addModuleCleanup collections contextlib difflib \
     doModuleCleanups enterModuleContext expectedFailure functools pprint re result safe_repr skip skipIf skipUnless \
     strclass sys time traceback types warnings"),
    ("unittest.loader", "\
     TestLoader VALID_MODULE_NAME case defaultTestLoader fnmatch fnmatchcase functools os re suite sys traceback \
     types util"),
    ("unittest.main", "\
     MAIN_EXAMPLES MODULE_EXAMPLES TestProgram argparse installHandler loader main os runner sys"),
    ("unittest.mock", "\
     ANY AsyncMock DEFAULT FILTER_DIR MagicMock Mock NonCallableMagicMock NonCallableMock PropertyMock ThreadingMock \
     call create_autospec mock_open patch seal sentinel"),
    ("unittest.result", "\
     STDERR_LINE STDOUT_LINE TestResult failfast io sys traceback util wraps"),
    ("unittest.runner", "\
     TextTestResult TextTestRunner get_theme registerResult result sys time warnings"),
    ("unittest.signals", "\
     installHandler registerResult removeHandler removeResult signal weakref wraps"),
    ("unittest.suite", "\
     BaseTestSuite TestSuite case sys util"),
    ("unittest.util", "\
     Counter commonprefix namedtuple safe_repr sorted_list_difference strclass three_way_cmp \
     unorderable_list_difference"),
    ("urllib", "\
     error parse request response"),
    ("urllib.error", "\
     ContentTooShortError HTTPError URLError"),
    ("urllib.parse", "\
     DefragResult DefragResultBytes ParseResult ParseResultBytes SplitResult SplitResultBytes parse_qs parse_qsl \
     quote quote_from_bytes quote_plus unquote unquote_plus unquote_to_bytes urldefrag urlencode urljoin urlparse \
     urlsplit urlunparse urlunsplit"),
    ("urllib.request", "\
     AbstractBasicAuthHandler AbstractDigestAuthHandler BaseHandler CacheFTPHandler DataHandler FTPHandler \
     FileHandler HTTPBasicAuthHandler HTTPCookieProcessor HTTPDefaultErrorHandler HTTPDigestAuthHandler \
     HTTPErrorProcessor HTTPHandler HTTPPasswordMgr HTTPPasswordMgrWithDefaultRealm HTTPPasswordMgrWithPriorAuth \
     HTTPRedirectHandler HTTPSHandler OpenerDirector ProxyBasicAuthHandler ProxyDigestAuthHandler ProxyHandler \
     Request UnknownHandler build_opener getproxies install_opener pathname2url url2pathname urlcleanup urlopen \
     urlretrieve"),
    ("urllib.response", "\
     addbase addclosehook addinfo addinfourl"),
    ("urllib.robotparser", "\
     RobotFileParser"),
    ("uuid", "\
     Enum MAX NAMESPACE_DNS NAMESPACE_OID NAMESPACE_URL NAMESPACE_X500 NIL RESERVED_FUTURE RESERVED_MICROSOFT \
     RESERVED_NCS RFC_4122 SafeUUID UUID bytes_ getnode int_ main os sys time uuid1 uuid3 uuid4 uuid5 uuid6 uuid7 \
     uuid8"),
    ("warnings", "\
     catch_warnings deprecated filterwarnings formatwarning resetwarnings showwarning simplefilter warn \
     warn_explicit"),
    ("wave", "\
     Error Wave_read Wave_write open"),
    ("weakref", "\
     CallableProxyType ProxyType ProxyTypes ReferenceType WeakKeyDictionary WeakMethod WeakSet WeakValueDictionary \
     finalize getweakrefcount getweakrefs proxy ref"),
    ("webbrowser", "\
     Error get open open_new open_new_tab register"),
    ("wsgiref", "\
    "),
    ("wsgiref.handlers", "\
     BaseCGIHandler BaseHandler CGIHandler IISCGIHandler SimpleHandler read_environ"),
    ("wsgiref.headers", "\
     Headers re tspecials"),
    ("wsgiref.simple_server", "\
     WSGIRequestHandler WSGIServer demo_app make_server"),
    ("wsgiref.types", "\
     ErrorStream FileWrapper InputStream StartResponse WSGIApplication WSGIEnvironment"),
    ("wsgiref.util", "\
     FileWrapper application_uri guess_scheme is_hop_by_hop request_uri setup_testing_defaults shift_path_info"),
    ("wsgiref.validate", "\
     validator"),
    ("xml", "\
     dom etree parsers sax"),
    ("xml.dom", "\
     DOMException DOMSTRING_SIZE_ERR DomstringSizeErr EMPTY_NAMESPACE EMPTY_PREFIX HIERARCHY_REQUEST_ERR \
     HierarchyRequestErr INDEX_SIZE_ERR INUSE_ATTRIBUTE_ERR INVALID_ACCESS_ERR INVALID_CHARACTER_ERR \
     INVALID_MODIFICATION_ERR INVALID_STATE_ERR IndexSizeErr InuseAttributeErr InvalidAccessErr InvalidCharacterErr \
     InvalidModificationErr InvalidStateErr NAMESPACE_ERR NOT_FOUND_ERR NOT_SUPPORTED_ERR NO_DATA_ALLOWED_ERR \
     NO_MODIFICATION_ALLOWED_ERR NamespaceErr NoDataAllowedErr NoModificationAllowedErr Node NotFoundErr \
     NotSupportedErr SYNTAX_ERR SyntaxErr UserDataHandler VALIDATION_ERR ValidationErr WRONG_DOCUMENT_ERR \
     WrongDocumentErr XHTML_NAMESPACE XMLNS_NAMESPACE XML_NAMESPACE domreg getDOMImplementation \
     registerDOMImplementation"),
    ("xml.dom.NodeFilter", "\
     NodeFilter"),
    ("xml.dom.domreg", "\
     getDOMImplementation registerDOMImplementation registered sys well_known_implementations"),
    ("xml.dom.expatbuilder", "\
     CDATA_SECTION_NODE DOCUMENT_NODE EMPTY_NAMESPACE EMPTY_PREFIX ElementInfo ExpatBuilder ExpatBuilderNS \
     FILTER_ACCEPT FILTER_INTERRUPT FILTER_REJECT FILTER_SKIP FilterCrutch FilterVisibilityController \
     FragmentBuilder FragmentBuilderNS InternalSubsetExtractor Namespaces Node NodeFilter ParseEscape Rejecter \
     Skipper TEXT_NODE XMLNS_NAMESPACE expat makeBuilder minidom parse parseFragment parseFragmentString parseString \
     theDOMImplementation xmlbuilder"),
    ("xml.dom.minicompat", "\
     EmptyNodeList NodeList StringTypes defproperty"),
    ("xml.dom.minidom", "\
     Attr AttributeList CDATASection CharacterData Childless Comment DOMImplementation DOMImplementationLS Document \
     DocumentFragment DocumentLS DocumentType EMPTY_NAMESPACE EMPTY_PREFIX Element ElementInfo EmptyNodeList Entity \
     Identified NamedNodeMap Node NodeList Notation ProcessingInstruction ReadOnlySequentialNamedNodeMap StringTypes \
     Text TypeInfo XMLNS_NAMESPACE defproperty domreg getDOMImplementation io parse parseString xml"),
    ("xml.dom.pulldom", "\
     CHARACTERS COMMENT DOMEventStream END_DOCUMENT END_ELEMENT ErrorHandler IGNORABLE_WHITESPACE \
     PROCESSING_INSTRUCTION PullDOM SAX2DOM START_DOCUMENT START_ELEMENT default_bufsize parse parseString xml"),
    ("xml.dom.xmlbuilder", "\
     DOMBuilder DOMEntityResolver DOMInputSource"),
    ("xml.etree", "\
    "),
    ("xml.etree.ElementInclude", "\
     DEFAULT_MAX_INCLUSION_DEPTH ElementTree FatalIncludeError LimitedRecursiveIncludeError XINCLUDE \
     XINCLUDE_FALLBACK XINCLUDE_INCLUDE copy default_loader include urljoin"),
    ("xml.etree.ElementPath", "\
     find findall findtext get_parent_map iterfind ops prepare_child prepare_descendant prepare_parent \
     prepare_predicate prepare_self prepare_star re xpath_tokenizer xpath_tokenizer_re"),
    ("xml.etree.ElementTree", "\
     C14NWriterTarget Comment Element ElementTree PI ParseError ProcessingInstruction QName SubElement TreeBuilder \
     VERSION XML XMLID XMLParser XMLPullParser canonicalize dump fromstring fromstringlist indent iselement \
     iterparse parse register_namespace tostring tostringlist"),
    ("xml.etree.cElementTree", "\
     C14NWriterTarget Comment Element ElementTree PI ParseError ProcessingInstruction QName SubElement TreeBuilder \
     VERSION XML XMLID XMLParser XMLPullParser canonicalize dump fromstring fromstringlist indent iselement \
     iterparse parse register_namespace tostring tostringlist"),
    ("xml.parsers", "\
     expat"),
    ("xml.parsers.expat", "\
     EXPAT_VERSION ErrorString ExpatError ParserCreate XMLParserType XML_PARAM_ENTITY_PARSING_ALWAYS \
     XML_PARAM_ENTITY_PARSING_NEVER XML_PARAM_ENTITY_PARSING_UNLESS_STANDALONE error errors expat_CAPI features \
     model native_encoding sys version_info"),
    ("xml.sax", "\
     ContentHandler ErrorHandler InputSource SAXException SAXNotRecognizedException SAXNotSupportedException \
     SAXParseException SAXReaderNotAvailable default_parser_list make_parser parse parseString"),
    ("xml.sax.expatreader", "\
     AttributesImpl AttributesNSImpl ExpatLocator ExpatParser SAXException SAXNotRecognizedException \
     SAXNotSupportedException SAXParseException SAXReaderNotAvailable create_parser expat feature_external_ges \
     feature_external_pes feature_namespace_prefixes feature_namespaces feature_string_interning feature_validation \
     handler property_interning_dict property_xml_string saxutils version xmlreader"),
    ("xml.sax.handler", "\
     ContentHandler DTDHandler EntityResolver ErrorHandler LexicalHandler all_features all_properties \
     feature_external_ges feature_external_pes feature_namespace_prefixes feature_namespaces \
     feature_string_interning feature_validation property_declaration_handler property_dom_node property_encoding \
     property_interning_dict property_lexical_handler property_xml_string version"),
    ("xml.sax.saxutils", "\
     XMLFilterBase XMLGenerator codecs escape handler io os prepare_input_source quoteattr unescape urllib xmlreader"),
    ("xml.sax.xmlreader", "\
     AttributesImpl AttributesNSImpl IncrementalParser InputSource Locator SAXNotRecognizedException \
     SAXNotSupportedException XMLReader handler"),
    ("xmlrpc", "\
    "),
    ("xmlrpc.client", "\
     APPLICATION_ERROR Binary Boolean BytesIO DateTime Decimal Error ExpatParser FastMarshaller FastParser \
     FastUnmarshaller Fault GzipDecodedResponse INTERNAL_ERROR INVALID_ENCODING_CHAR INVALID_METHOD_PARAMS \
     INVALID_XMLRPC MAXINT METHOD_NOT_FOUND MININT Marshaller MultiCall MultiCallIterator NOT_WELLFORMED_ERROR \
     PARSE_ERROR ProtocolError ResponseError SERVER_ERROR SYSTEM_ERROR SafeTransport Server ServerProxy \
     TRANSPORT_ERROR Transport UNSUPPORTED_ENCODING Unmarshaller WRAPPERS base64 boolean datetime dumps errno escape \
     expat getparser gzip gzip_decode gzip_encode http loads sys time urllib"),
    ("xmlrpc.server", "\
     BaseHTTPRequestHandler CGIXMLRPCRequestHandler DocCGIXMLRPCRequestHandler DocXMLRPCRequestHandler \
     DocXMLRPCServer Fault MultiPathXMLRPCServer ServerHTMLDoc SimpleXMLRPCDispatcher SimpleXMLRPCRequestHandler \
     SimpleXMLRPCServer XMLRPCDocGenerator dumps fcntl gzip_decode gzip_encode html http list_public_methods loads \
     os partial pydoc re resolve_dotted_attribute signature socketserver sys traceback"),
    ("zipapp", "\
     ZipAppError create_archive get_interpreter"),
    ("zipfile", "\
     BadZipFile BadZipfile LargeZipFile Path PyZipFile ZIP_BZIP2 ZIP_DEFLATED ZIP_LZMA ZIP_STORED ZIP_ZSTANDARD \
     ZipFile ZipInfo error is_zipfile"),
    ("zipimport", "\
     ZipImportError zipimporter"),
    ("zlib", "\
     DEFLATED DEF_BUF_SIZE DEF_MEM_LEVEL MAX_WBITS ZLIB_RUNTIME_VERSION ZLIB_VERSION Z_BEST_COMPRESSION Z_BEST_SPEED \
     Z_BLOCK Z_DEFAULT_COMPRESSION Z_DEFAULT_STRATEGY Z_FILTERED Z_FINISH Z_FIXED Z_FULL_FLUSH Z_HUFFMAN_ONLY \
     Z_NO_COMPRESSION Z_NO_FLUSH Z_PARTIAL_FLUSH Z_RLE Z_SYNC_FLUSH Z_TREES adler32 compress compressobj crc32 \
     decompress decompressobj error"),
    ("zoneinfo", "\
     InvalidTZPathWarning TZPATH ZoneInfo ZoneInfoNotFoundError available_timezones reset_tzpath"),
];
