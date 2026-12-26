// parse original template expressions without a synthetic wrapper.
const TypeScript = require('../typescript/grammar');
module.exports = grammar(TypeScript, {
  name: 'typescript_expression',
  rules: { program: $ => $.expression },
});
