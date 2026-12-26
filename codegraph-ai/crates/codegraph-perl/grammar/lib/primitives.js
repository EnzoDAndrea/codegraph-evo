module.exports = {
  primitive: $ => choice(
    $.number,
    $.boolean
  ),
  number: $ => {
    // codegraph (toke.c scan_num): underscores anywhere after the prefix (`0x_1234`), the `0o` octal
    // prefix (5.34), and hexadecimal/octal/binary floating point, whose `.` fraction needs the `p` exponent
    // (`0x1.62e4p-1`, `0x1p60`; without `p`, `0x1.2` is `0x1` `.` `2`)
    const binaryExponent = /[pP][+-]?\d[\d_]*/
    const hexLiteral = seq(
      choice('0x', '0X'),
      /[\da-fA-F_]*/,
      optional(seq(optional(/\.[\da-fA-F_]*/), binaryExponent))
    )

    const decimalDigits = /\d(_?\d)*/
    const exponentPart = seq(choice('e', 'E'), optional(choice('-', '+')), decimalDigits)

    const binaryLiteral = seq(choice('0b', '0B'), /[01_]*/, optional(seq(optional(/\.[01_]*/), binaryExponent)))

    const octalLiteral = choice(
      seq('0', /[0-7](_?[0-7])*/, optional(seq(optional(/\.[0-7_]*/), binaryExponent))),
      seq(choice('0o', '0O'), /[0-7_]*/, optional(seq(optional(/\.[0-7_]*/), binaryExponent)))
    )

    const decimalIntegerLiteral = choice(
      '0',
      seq(/[1-9]/, optional(seq(optional('_'), decimalDigits)))
    )

    const decimalLiteral = choice(
      // 111.555e99
      seq(decimalIntegerLiteral, '.', optional(decimalDigits), optional(exponentPart)),
      // .555e99
      seq('.', decimalDigits, optional(exponentPart)),
      // 111e99
      seq(decimalIntegerLiteral, exponentPart),
      // 111
      decimalDigits
    )

    return token(choice(
      decimalLiteral,
      hexLiteral,
      binaryLiteral,
      octalLiteral
    ))
  },
  boolean: $ => choice('true', 'false')
}
