# 1 == 1.0, 2r == 2 and 0i == 0 in Ruby, so these bodies are identical.
def one(x)
  y = x * 1 + 2r - 0i
  [y, y + 1, { a: y }]
end

def one(x)
  y = x * 1.0 + 2 - 0
  [y, y + 1, { a: y }]
end
