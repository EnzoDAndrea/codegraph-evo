// Created by Enzo D'Andrea <dandreaenzo@gmail.com>.
//! what the classes of the Python standard library most often used as a base declare or
//! assign (Python 3.13; the members of `object` only under `builtins.object`). A name in the list may come from that base; any
//! other name does not, so the lookup may go on to the next class.

pub(super) const BASES: &[(&str, &str)] = &[
    ("builtins.object", "\
     __class__ __delattr__ __dir__ __doc__ __eq__ __format__ __ge__ __getattribute__ __getstate__ __gt__ __hash__ \
     __init__ __init_subclass__ __le__ __lt__ __ne__ __new__ __reduce__ __reduce_ex__ __repr__ __setattr__ \
     __sizeof__ __str__ __subclasshook__"),
    ("builtins.dict", "\
     __class_getitem__ __contains__ __delitem__ __getitem__ __ior__ __iter__ __len__ __or__ __reversed__ __ror__ \
     __setitem__ clear copy fromkeys get items keys pop popitem setdefault update values"),
    ("builtins.list", "\
     __add__ __class_getitem__ __contains__ __delitem__ __getitem__ __iadd__ __imul__ __iter__ __len__ __mul__ \
     __reversed__ __rmul__ __setitem__ append clear copy count extend index insert pop remove reverse sort"),
    ("builtins.tuple", "\
     __add__ __class_getitem__ __contains__ __getitem__ __getnewargs__ __iter__ __len__ __mul__ __rmul__ count index"),
    ("builtins.set", "\
     __and__ __class_getitem__ __contains__ __iand__ __ior__ __isub__ __iter__ __ixor__ __len__ __or__ __rand__ \
     __ror__ __rsub__ __rxor__ __sub__ __xor__ add clear copy difference difference_update discard intersection \
     intersection_update isdisjoint issubset issuperset pop remove symmetric_difference symmetric_difference_update \
     union update"),
    ("builtins.frozenset", "\
     __and__ __class_getitem__ __contains__ __iter__ __len__ __or__ __rand__ __ror__ __rsub__ __rxor__ __sub__ \
     __xor__ copy difference intersection isdisjoint issubset issuperset symmetric_difference union"),
    ("builtins.str", "\
     __add__ __contains__ __getitem__ __getnewargs__ __iter__ __len__ __mod__ __mul__ __rmod__ __rmul__ capitalize \
     casefold center count encode endswith expandtabs find format format_map index isalnum isalpha isascii isdecimal \
     isdigit isidentifier islower isnumeric isprintable isspace istitle isupper join ljust lower lstrip maketrans \
     partition removeprefix removesuffix replace rfind rindex rjust rpartition rsplit rstrip split splitlines \
     startswith strip swapcase title translate upper zfill"),
    ("builtins.bytes", "\
     __add__ __buffer__ __bytes__ __contains__ __getitem__ __getnewargs__ __iter__ __len__ __mod__ __mul__ __rmod__ \
     __rmul__ capitalize center count decode endswith expandtabs find fromhex hex index isalnum isalpha isascii \
     isdigit islower isspace istitle isupper join ljust lower lstrip maketrans partition removeprefix removesuffix \
     replace rfind rindex rjust rpartition rsplit rstrip split splitlines startswith strip swapcase title translate \
     upper zfill"),
    ("builtins.int", "\
     __abs__ __add__ __and__ __bool__ __ceil__ __divmod__ __float__ __floor__ __floordiv__ __getnewargs__ __index__ \
     __int__ __invert__ __lshift__ __mod__ __mul__ __neg__ __or__ __pos__ __pow__ __radd__ __rand__ __rdivmod__ \
     __rfloordiv__ __rlshift__ __rmod__ __rmul__ __ror__ __round__ __rpow__ __rrshift__ __rshift__ __rsub__ \
     __rtruediv__ __rxor__ __sub__ __truediv__ __trunc__ __xor__ as_integer_ratio bit_count bit_length conjugate \
     denominator from_bytes imag is_integer numerator real to_bytes"),
    ("builtins.float", "\
     __abs__ __add__ __bool__ __ceil__ __divmod__ __float__ __floor__ __floordiv__ __getformat__ __getnewargs__ \
     __int__ __mod__ __mul__ __neg__ __pos__ __pow__ __radd__ __rdivmod__ __rfloordiv__ __rmod__ __rmul__ __round__ \
     __rpow__ __rsub__ __rtruediv__ __sub__ __truediv__ __trunc__ as_integer_ratio conjugate fromhex hex imag \
     is_integer real"),
    ("builtins.type", "\
     __abstractmethods__ __annotations__ __base__ __bases__ __basicsize__ __call__ __dict__ __dictoffset__ __flags__ \
     __instancecheck__ __itemsize__ __module__ __mro__ __name__ __or__ __prepare__ __qualname__ __ror__ \
     __subclasscheck__ __subclasses__ __text_signature__ __type_params__ __weakrefoffset__ mro"),
    ("collections.OrderedDict", "\
     __class_getitem__ __contains__ __delitem__ __dict__ __getitem__ __ior__ __iter__ __len__ __or__ __reversed__ \
     __ror__ __setitem__ clear copy fromkeys get items keys move_to_end pop popitem setdefault update values"),
    ("collections.defaultdict", "\
     __class_getitem__ __contains__ __copy__ __delitem__ __getitem__ __ior__ __iter__ __len__ __missing__ __module__ \
     __or__ __reversed__ __ror__ __setitem__ clear copy default_factory fromkeys get items keys pop popitem \
     setdefault update values"),
    ("collections.Counter", "\
     __add__ __and__ __class_getitem__ __contains__ __delitem__ __dict__ __firstlineno__ __getitem__ __iadd__ \
     __iand__ __ior__ __isub__ __iter__ __len__ __missing__ __module__ __neg__ __or__ __pos__ __reversed__ __ror__ \
     __setitem__ __static_attributes__ __sub__ __weakref__ _keep_positive clear copy elements fromkeys get items \
     keys most_common pop popitem setdefault subtract total update values"),
    ("collections.deque", "\
     __add__ __class_getitem__ __contains__ __copy__ __delitem__ __getitem__ __iadd__ __imul__ __iter__ __len__ \
     __module__ __mul__ __reversed__ __rmul__ __setitem__ append appendleft clear copy count extend extendleft index \
     insert maxlen pop popleft remove reverse rotate"),
    ("collections.UserDict", "\
     _MutableMapping__marker __abstractmethods__ __class_getitem__ __contains__ __copy__ __delitem__ __dict__ \
     __firstlineno__ __getitem__ __ior__ __iter__ __len__ __module__ __or__ __reversed__ __ror__ __setitem__ \
     __slots__ __static_attributes__ __weakref__ _abc_impl clear copy data fromkeys get items keys pop popitem \
     setdefault update values"),
    ("collections.UserList", "\
     _UserList__cast __abstractmethods__ __add__ __class_getitem__ __contains__ __copy__ __delitem__ __dict__ \
     __firstlineno__ __getitem__ __iadd__ __imul__ __iter__ __len__ __module__ __mul__ __radd__ __reversed__ \
     __rmul__ __setitem__ __slots__ __static_attributes__ __weakref__ _abc_impl append clear copy count data extend \
     index insert pop remove reverse sort"),
    ("unittest.TestCase", "\
     __call__ __dict__ __firstlineno__ __module__ __static_attributes__ __weakref__ _addDuration _addExpectedFailure \
     _addUnexpectedSuccess _assertNotWarns _baseAssertEqual _callCleanup _callSetUp _callTearDown _callTestMethod \
     _cleanups _diffThreshold _formatMessage _getAssertEqualityFunc _outcome _subtest _testMethodDoc _testMethodName \
     _truncateMessage _type_equality_funcs addClassCleanup addCleanup addTypeEqualityFunc assertAlmostEqual \
     assertCountEqual assertDictEqual assertEqual assertFalse assertGreater assertGreaterEqual assertIn assertIs \
     assertIsInstance assertIsNone assertIsNot assertIsNotNone assertLess assertLessEqual assertListEqual assertLogs \
     assertMultiLineEqual assertNoLogs assertNotAlmostEqual assertNotEqual assertNotIn assertNotIsInstance \
     assertNotRegex assertRaises assertRaisesRegex assertRegex assertSequenceEqual assertSetEqual assertTrue \
     assertTupleEqual assertWarns assertWarnsRegex countTestCases debug defaultTestResult doClassCleanups doCleanups \
     enterClassContext enterContext fail failureException id longMessage maxDiff run setUp setUpClass \
     shortDescription skipTest subTest tearDown tearDownClass"),
    ("unittest.IsolatedAsyncioTestCase", "\
     __call__ __del__ __dict__ __firstlineno__ __module__ __static_attributes__ __weakref__ _addDuration \
     _addExpectedFailure _addUnexpectedSuccess _assertNotWarns _asyncioRunner _asyncioTestContext _baseAssertEqual \
     _callAsync _callCleanup _callMaybeAsync _callSetUp _callTearDown _callTestMethod _classSetupFailed \
     _class_cleanups _cleanups _diffThreshold _formatMessage _getAssertEqualityFunc _outcome _setupAsyncioRunner \
     _subtest _tearDownAsyncioRunner _testMethodDoc _testMethodName _truncateMessage _type_equality_funcs \
     addAsyncCleanup addClassCleanup addCleanup addTypeEqualityFunc assertAlmostEqual assertCountEqual \
     assertDictEqual assertEqual assertFalse assertGreater assertGreaterEqual assertIn assertIs assertIsInstance \
     assertIsNone assertIsNot assertIsNotNone assertLess assertLessEqual assertListEqual assertLogs \
     assertMultiLineEqual assertNoLogs assertNotAlmostEqual assertNotEqual assertNotIn assertNotIsInstance \
     assertNotRegex assertRaises assertRaisesRegex assertRegex assertSequenceEqual assertSetEqual assertTrue \
     assertTupleEqual assertWarns assertWarnsRegex asyncSetUp asyncTearDown countTestCases debug defaultTestResult \
     doClassCleanups doCleanups enterAsyncContext enterClassContext enterContext fail failureException id \
     longMessage loop_factory maxDiff run setUp setUpClass shortDescription skipTest subTest tearDown tearDownClass"),
    ("threading.Thread", "\
     __dict__ __firstlineno__ __module__ __static_attributes__ __weakref__ _after_fork _args _bootstrap \
     _bootstrap_inner _daemonic _delete _handle _ident _initialized _invoke_excepthook _kwargs _name _native_id \
     _set_ident _set_native_id _started _stderr _target daemon getName ident isDaemon is_alive join name native_id \
     run setDaemon setName start"),
    ("threading.local", "\
     __module__"),
    ("json.JSONEncoder", "\
     __dict__ __firstlineno__ __module__ __static_attributes__ __weakref__ allow_nan check_circular default encode \
     ensure_ascii indent item_separator iterencode key_separator skipkeys sort_keys"),
    ("json.JSONDecoder", "\
     __dict__ __firstlineno__ __module__ __static_attributes__ __weakref__ decode memo object_hook object_pairs_hook \
     parse_array parse_constant parse_float parse_int parse_object parse_string raw_decode scan_once strict"),
    ("logging.Handler", "\
     __dict__ __firstlineno__ __module__ __static_attributes__ __weakref__ _at_fork_reinit _closed _name acquire \
     addFilter close createLock emit filter filters flush format formatter get_name handle handleError level lock \
     name release removeFilter setFormatter setLevel set_name"),
    ("logging.StreamHandler", "\
     __class_getitem__ __dict__ __firstlineno__ __module__ __static_attributes__ __weakref__ _at_fork_reinit _closed \
     _name acquire addFilter close createLock emit filter filters flush format formatter get_name handle handleError \
     level lock name release removeFilter setFormatter setLevel setStream set_name stream terminator"),
    ("logging.Formatter", "\
     __dict__ __firstlineno__ __module__ __static_attributes__ __weakref__ _fmt _style converter datefmt \
     default_msec_format default_time_format format formatException formatMessage formatStack formatTime usesTime"),
    ("logging.Filter", "\
     __dict__ __firstlineno__ __module__ __static_attributes__ __weakref__ filter name nlen"),
    ("logging.LoggerAdapter", "\
     __class_getitem__ __dict__ __firstlineno__ __module__ __static_attributes__ __weakref__ _log critical debug \
     error exception extra getEffectiveLevel hasHandlers info isEnabledFor log logger manager merge_extra name \
     process setLevel warn warning"),
    ("html.parser.HTMLParser", "\
     CDATA_CONTENT_ELEMENTS _HTMLParser__starttag_text __dict__ __firstlineno__ __module__ __starttag_text \
     __static_attributes__ __weakref__ _decl_otherchars _parse_doctype_attlist _parse_doctype_element \
     _parse_doctype_entity _parse_doctype_notation _parse_doctype_subset _scan_name cdata_elem \
     check_for_whole_start_tag clear_cdata_mode close convert_charrefs feed get_starttag_text getpos goahead \
     handle_charref handle_comment handle_data handle_decl handle_endtag handle_entityref handle_pi \
     handle_startendtag handle_starttag interesting lasttag lineno offset parse_bogus_comment parse_comment \
     parse_declaration parse_endtag parse_html_declaration parse_marked_section parse_pi parse_starttag rawdata \
     reset set_cdata_mode unknown_decl updatepos"),
    ("http.server.BaseHTTPRequestHandler", "\
     MessageClass __dict__ __firstlineno__ __module__ __static_attributes__ __weakref__ _control_char_table \
     _headers_buffer address_string client_address close_connection command connection date_time_string \
     default_request_version disable_nagle_algorithm end_headers error_content_type error_message_format finish \
     flush_headers handle handle_expect_100 handle_one_request headers log_date_time_string log_error log_message \
     log_request monthname parse_request path protocol_version raw_requestline rbufsize request request_version \
     requestline responses rfile send_error send_header send_response send_response_only server server_version setup \
     sys_version timeout version_string wbufsize weekdayname wfile"),
    ("http.server.SimpleHTTPRequestHandler", "\
     MessageClass __dict__ __firstlineno__ __module__ __static_attributes__ __weakref__ _control_char_table \
     _encodings_map_default _headers_buffer address_string client_address close_connection command connection \
     copyfile date_time_string default_request_version directory disable_nagle_algorithm do_GET do_HEAD end_headers \
     error_content_type error_message_format extensions_map finish flush_headers guess_type handle handle_expect_100 \
     handle_one_request headers index_pages list_directory log_date_time_string log_error log_message log_request \
     monthname parse_request path protocol_version raw_requestline rbufsize request request_version requestline \
     responses rfile send_error send_head send_header send_response send_response_only server server_version setup \
     sys_version timeout translate_path version_string wbufsize weekdayname wfile"),
    ("http.server.HTTPServer", "\
     RequestHandlerClass __dict__ __enter__ __exit__ __firstlineno__ __is_shut_down __module__ __shutdown_request \
     __static_attributes__ __weakref__ _handle_request_noblock address_family allow_reuse_address allow_reuse_port \
     close_request fileno finish_request get_request handle_error handle_request handle_timeout process_request \
     request_queue_size serve_forever server_activate server_address server_bind server_close server_name \
     server_port service_actions shutdown shutdown_request socket socket_type timeout verify_request"),
    ("http.server.ThreadingHTTPServer", "\
     RequestHandlerClass __dict__ __enter__ __exit__ __firstlineno__ __is_shut_down __module__ __shutdown_request \
     __static_attributes__ __weakref__ _handle_request_noblock _threads address_family allow_reuse_address \
     allow_reuse_port block_on_close close_request daemon_threads fileno finish_request get_request handle_error \
     handle_request handle_timeout process_request process_request_thread request_queue_size serve_forever \
     server_activate server_address server_bind server_close server_name server_port service_actions shutdown \
     shutdown_request socket socket_type timeout verify_request"),
    ("socketserver.ThreadingMixIn", "\
     __dict__ __firstlineno__ __module__ __static_attributes__ __weakref__ _threads block_on_close daemon_threads \
     process_request process_request_thread server_close"),
    ("argparse.Action", "\
     __call__ __dict__ __firstlineno__ __module__ __static_attributes__ __weakref__ _get_args _get_kwargs choices \
     const default deprecated dest format_usage help metavar nargs option_strings required type"),
    ("argparse.ArgumentParser", "\
     __dict__ __firstlineno__ __module__ __static_attributes__ __weakref__ _action_groups _actions _add_action \
     _add_container_actions _check_conflict _check_value _defaults _get_args _get_formatter _get_handler _get_kwargs \
     _get_nargs_pattern _get_option_tuples _get_optional_actions _get_optional_kwargs _get_positional_actions \
     _get_positional_kwargs _get_value _get_values _handle_conflict_error _handle_conflict_resolve \
     _has_negative_number_optionals _match_argument _match_arguments_partial _mutually_exclusive_groups \
     _negative_number_matcher _option_string_actions _optionals _parse_known_args _parse_known_args2 _parse_optional \
     _pop_action_class _positionals _print_message _read_args_from_files _registries _registry_get _remove_action \
     _subparsers _warning add_argument add_argument_group add_help add_mutually_exclusive_group add_subparsers \
     allow_abbrev argument_default conflict_handler convert_arg_line_to_args description epilog error exit \
     exit_on_error format_help format_usage formatter_class fromfile_prefix_chars get_default parse_args \
     parse_intermixed_args parse_known_args parse_known_intermixed_args prefix_chars print_help print_usage prog \
     register set_defaults usage"),
    ("argparse.HelpFormatter", "\
     _Section __dict__ __firstlineno__ __module__ __static_attributes__ __weakref__ _action_max_length _add_item \
     _current_indent _current_section _dedent _expand_help _fill_text _format_action _format_action_invocation \
     _format_actions_usage _format_args _format_text _format_usage _get_actions_usage_parts \
     _get_default_metavar_for_optional _get_default_metavar_for_positional _get_help_string _indent \
     _indent_increment _iter_indented_subactions _join_parts _level _long_break_matcher _max_help_position \
     _metavar_formatter _prog _root_section _split_lines _whitespace_matcher _width add_argument add_arguments \
     add_text add_usage end_section format_help formatter heading items parent start_section"),
    ("ast.NodeVisitor", "\
     __dict__ __firstlineno__ __module__ __static_attributes__ __weakref__ generic_visit visit visit_Constant"),
    ("ast.NodeTransformer", "\
     __dict__ __firstlineno__ __module__ __static_attributes__ __weakref__ generic_visit visit visit_Constant"),
    ("string.Template", "\
     __dict__ __firstlineno__ __module__ __static_attributes__ __weakref__ _invalid braceidpattern delimiter flags \
     get_identifiers idpattern is_valid pattern safe_substitute substitute template"),
    ("cmd.Cmd", "\
     __dict__ __firstlineno__ __module__ __static_attributes__ __weakref__ cmdloop cmdqueue columnize complete \
     complete_help completedefault completekey completenames completion_matches default do_help doc_header \
     doc_leader emptyline get_names identchars intro lastcmd misc_header nohelp old_completer onecmd parseline \
     postcmd postloop precmd preloop print_topics prompt ruler stdin stdout undoc_header use_rawinput"),
    ("contextlib.ContextDecorator", "\
     __call__ __dict__ __firstlineno__ __module__ __static_attributes__ __weakref__ _recreate_cm"),
    ("contextlib.AbstractContextManager", "\
     __abstractmethods__ __class_getitem__ __enter__ __exit__ __firstlineno__ __module__ __slots__ \
     __static_attributes__ _abc_impl"),
    ("contextlib.AbstractAsyncContextManager", "\
     __abstractmethods__ __aenter__ __aexit__ __class_getitem__ __firstlineno__ __module__ __slots__ \
     __static_attributes__ _abc_impl"),
    ("multiprocessing.Process", "\
     _Popen __dict__ __firstlineno__ __module__ __static_attributes__ __weakref__ _after_fork _args _bootstrap \
     _check_closed _closed _config _identity _kwargs _name _parent_name _parent_pid _popen _sentinel _start_method \
     _target authkey close daemon exitcode ident is_alive join kill name pid run sentinel start terminate"),
    ("asyncio.Protocol", "\
     __firstlineno__ __module__ __slots__ __static_attributes__ connection_lost connection_made data_received \
     eof_received pause_writing resume_writing"),
    ("asyncio.DatagramProtocol", "\
     __firstlineno__ __module__ __slots__ __static_attributes__ connection_lost connection_made datagram_received \
     error_received pause_writing resume_writing"),
    ("io.StringIO", "\
     __del__ __dict__ __enter__ __exit__ __iter__ __module__ __next__ __setstate__ _checkClosed _checkReadable \
     _checkSeekable _checkWritable close closed detach encoding errors fileno flush getvalue isatty line_buffering \
     newlines read readable readline readlines seek seekable tell truncate writable write writelines"),
    ("io.BytesIO", "\
     __del__ __dict__ __enter__ __exit__ __iter__ __module__ __next__ __setstate__ _checkClosed _checkReadable \
     _checkSeekable _checkWritable close closed detach fileno flush getbuffer getvalue isatty read read1 readable \
     readinto readinto1 readline readlines seek seekable tell truncate writable write writelines"),
    ("io.RawIOBase", "\
     __abstractmethods__ __del__ __dict__ __enter__ __exit__ __firstlineno__ __iter__ __module__ __next__ \
     __static_attributes__ _abc_impl _checkClosed _checkReadable _checkSeekable _checkWritable close closed fileno \
     flush isatty read readable readall readinto readline readlines seek seekable tell truncate writable write \
     writelines"),
    ("io.TextIOWrapper", "\
     _CHUNK_SIZE __del__ __dict__ __enter__ __exit__ __iter__ __module__ __next__ _checkClosed _checkReadable \
     _checkSeekable _checkWritable _finalizing buffer close closed detach encoding errors fileno flush isatty \
     line_buffering name newlines read readable readline readlines reconfigure seek seekable tell truncate writable \
     write write_through writelines"),
    ("collections.abc.Mapping", "\
     __abstractmethods__ __class_getitem__ __contains__ __firstlineno__ __getitem__ __iter__ __len__ __module__ \
     __reversed__ __slots__ __static_attributes__ _abc_impl get items keys values"),
    ("collections.abc.MutableMapping", "\
     _MutableMapping__marker __abstractmethods__ __class_getitem__ __contains__ __delitem__ __firstlineno__ \
     __getitem__ __iter__ __len__ __module__ __reversed__ __setitem__ __slots__ __static_attributes__ _abc_impl \
     clear get items keys pop popitem setdefault update values"),
    ("collections.abc.Sequence", "\
     __abstractmethods__ __class_getitem__ __contains__ __firstlineno__ __getitem__ __iter__ __len__ __module__ \
     __reversed__ __slots__ __static_attributes__ _abc_impl count index"),
    ("collections.abc.MutableSequence", "\
     __abstractmethods__ __class_getitem__ __contains__ __delitem__ __firstlineno__ __getitem__ __iadd__ __iter__ \
     __len__ __module__ __reversed__ __setitem__ __slots__ __static_attributes__ _abc_impl append clear count extend \
     index insert pop remove reverse"),
    ("collections.abc.Iterator", "\
     __abstractmethods__ __class_getitem__ __firstlineno__ __iter__ __module__ __next__ __slots__ \
     __static_attributes__ _abc_impl"),
    ("collections.abc.Iterable", "\
     __abstractmethods__ __class_getitem__ __firstlineno__ __iter__ __module__ __slots__ __static_attributes__ \
     _abc_impl"),
    ("collections.abc.Callable", "\
     __abstractmethods__ __call__ __class_getitem__ __firstlineno__ __module__ __slots__ __static_attributes__ \
     _abc_impl"),
    ("collections.abc.Hashable", "\
     __abstractmethods__ __firstlineno__ __module__ __slots__ __static_attributes__ _abc_impl"),
    ("collections.abc.Sized", "\
     __abstractmethods__ __firstlineno__ __len__ __module__ __slots__ __static_attributes__ _abc_impl"),
    ("collections.abc.Set", "\
     __abstractmethods__ __and__ __class_getitem__ __contains__ __firstlineno__ __iter__ __len__ __module__ __or__ \
     __rand__ __ror__ __rsub__ __rxor__ __slots__ __static_attributes__ __sub__ __xor__ _abc_impl _from_iterable \
     _hash isdisjoint"),
];
